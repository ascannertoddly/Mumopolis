//! How chat travels between a member and the host: one question, one answer.

use std::collections::{HashMap, HashSet};

use mumo_core::crypto::{self, Hash};
use mumo_core::history::{self, ChannelMessage, Envelope, Receipt, MAX_BLOB};
use mumo_core::identity::{DeviceId, PersonId};
use mumo_core::membership::{ChannelId, KeyId};
use mumo_core::wire::{Answer, Ask, Head, CHUNK};
use rusqlite::{params, OptionalExtension};

use super::{stamp, Changes, Delivery, Talk, MAX_FRESH};

/// The most one answer or push carries, apart from a single larger item.
const BATCH: usize = 1024 * 1024;
const BATCH_ITEMS: usize = 100;
/// Receipts sent at once.
const IDS: usize = 200;
/// Envelope IDs, and pictures asked for, named in one question or answer.
const NAMED: usize = 5000;
/// How long a receipt is kept, to tell whoever still holds the envelope.
const RECEIPT_MS: u64 = 400 * 24 * 60 * 60 * 1000;

/// A member's side of one connection to the host.
#[derive(Default)]
pub struct Sync {
    /// A question is on its way.
    busy: bool,
    /// The first answer is in, so what is ahead of us is known.
    ready: bool,
    pull_due: bool,
    /// The newest the host has of each stream, by channel and device.
    host_heads: HashMap<(ChannelId, DeviceId), u64>,
    /// The envelopes the host has.
    host_holding: HashSet<[u8; 16]>,
    /// Each with the pictures that must be here before it is sent: once it is,
    /// the host forgets them.
    acks: Vec<(Receipt, Vec<Hash>)>,
    /// Envelopes and pictures the host had no room for.
    full: HashSet<[u8; 16]>,
    full_pictures: HashSet<Hash>,
    offsets: HashMap<Hash, u32>,
    /// Pictures the host does not have.
    missing: HashSet<Hash>,
}

impl Sync {
    pub fn new() -> Self {
        Self {
            pull_due: true,
            ..Self::default()
        }
    }

    pub fn ready(&self) -> bool {
        self.ready
    }

    /// The host has something new, or room again.
    pub fn poke(&mut self) {
        self.pull_due = true;
        self.full.clear();
        self.full_pictures.clear();
        self.missing.clear();
    }
}

impl Talk<'_> {
    /// What to ask the host next, if nothing is on its way.
    pub fn next_ask(&self, sync: &mut Sync) -> anyhow::Result<Option<Ask>> {
        if sync.busy {
            return Ok(None);
        }
        let ask = self.choose(sync)?;
        sync.busy = ask.is_some();
        Ok(ask)
    }

    fn choose(&self, sync: &mut Sync) -> anyhow::Result<Option<Ask>> {
        if !sync.ready {
            sync.pull_due = false;
            return Ok(Some(self.pull()?));
        }
        if let Some(ask) = self.next_ack(sync)? {
            return Ok(Some(ask));
        }
        if let Some(ask) = self.next_upload(sync)? {
            return Ok(Some(ask));
        }
        if let Some(ask) = self.next_push(sync)? {
            return Ok(Some(ask));
        }
        // What holds back a receipt comes first.
        let awaited: Vec<Hash> = sync.acks.iter().flat_map(|a| a.1.clone()).collect();
        if let Some(ask) = self.next_download(sync, &awaited)? {
            return Ok(Some(ask));
        }
        if sync.pull_due {
            sync.pull_due = false;
            return Ok(Some(self.pull()?));
        }
        let wanted: Vec<Hash> = self
            .c()
            .prepare("SELECT id FROM wanted WHERE grp = ?1")?
            .query_map(params![self.group()], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        self.next_download(sync, &wanted)
    }

    fn next_ack(&self, sync: &mut Sync) -> anyhow::Result<Option<Ask>> {
        let mut ready = Vec::new();
        let mut waiting = Vec::new();
        for (receipt, pictures) in sync.acks.drain(..) {
            let mut here = true;
            for id in &pictures {
                here &= sync.missing.contains(id) || self.has_blob(id)?;
            }
            if here && ready.len() < IDS {
                ready.push(receipt);
            } else {
                waiting.push((receipt, pictures));
            }
        }
        sync.acks = waiting;
        Ok((!ready.is_empty()).then_some(Ask::Ack(ready)))
    }

    fn heads(&self) -> anyhow::Result<Vec<Head>> {
        Ok(self
            .c()
            .prepare("SELECT channel, device, seq, id FROM head WHERE grp = ?1")?
            .query_map(params![self.group()], |r| {
                Ok(Head {
                    channel: r.get(0)?,
                    device: r.get(1)?,
                    seq: u64::try_from(r.get::<_, i64>(2)?).unwrap_or(0),
                    id: r.get(3)?,
                })
            })?
            .collect::<Result<_, _>>()?)
    }

    fn pull(&self) -> anyhow::Result<Ask> {
        let holding = self
            .c()
            .prepare(
                "SELECT envelope FROM unsent WHERE grp = ?1
                 UNION SELECT envelope FROM held WHERE grp = ?1 LIMIT ?2",
            )?
            .query_map(params![self.group(), NAMED as i64], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        Ok(Ask::Pull {
            heads: self.heads()?,
            holding,
        })
    }

    fn next_upload(&self, sync: &mut Sync) -> anyhow::Result<Option<Ask>> {
        let uploads: Vec<(Hash, bool)> = self
            .c()
            .prepare("SELECT id, waiting FROM upload WHERE grp = ?1")?
            .query_map(params![self.group()], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let Some((id, waiting)) = uploads
            .into_iter()
            .find(|(id, _)| !sync.full_pictures.contains(id))
        else {
            return Ok(None);
        };
        let offset = sync.offsets.get(&id).copied().unwrap_or(0);
        let data: Vec<u8> = self.c().query_row(
            "SELECT data FROM blob WHERE grp = ?1 AND id = ?2",
            params![self.group(), id],
            |r| r.get(0),
        )?;
        let start = (offset as usize).min(data.len());
        let end = (start + CHUNK).min(data.len());
        Ok(Some(Ask::BlobPut {
            id,
            offset,
            total: u32::try_from(data.len())?,
            waiting,
            data: data[start..end].to_vec(),
        }))
    }

    /// Whether a picture still has to reach the host before what shows it.
    fn uploading(&self, picture: Option<Hash>) -> anyhow::Result<bool> {
        let Some(id) = picture else { return Ok(false) };
        Ok(self
            .c()
            .query_row(
                "SELECT 1 FROM upload WHERE grp = ?1 AND id = ?2",
                params![self.group(), id],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    /// CHT-20: what the host lacks, whoever wrote it.
    fn next_push(&self, sync: &mut Sync) -> anyhow::Result<Option<Ask>> {
        let mut size = 0;
        let mut messages = Vec::new();
        let state = self.log.state();
        for head in self.heads()? {
            let beyond = sync
                .host_heads
                .get(&(head.channel, head.device))
                .copied()
                .unwrap_or(0);
            if head.seq <= beyond || !state.has_channel(&head.channel) {
                continue;
            }
            let mut statement = self.c().prepare(
                "SELECT bytes, picture FROM wire WHERE grp = ?1 AND channel = ?2 AND device = ?3
                 AND seq > ?4 ORDER BY seq LIMIT 100",
            )?;
            let rows = statement.query_map(
                params![self.group(), head.channel, head.device, stamp(beyond)],
                |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Option<Hash>>(1)?)),
            )?;
            let mut any = false;
            for row in rows {
                let (bytes, picture) = row?;
                any = true;
                // Nothing may overtake a message whose picture is not there.
                if self.uploading(picture)? || size >= BATCH || messages.len() >= BATCH_ITEMS {
                    break;
                }
                size += bytes.len();
                messages.push(crypto::decode::<ChannelMessage>(&bytes, BATCH)?);
            }
            // Nothing of it is left here to give, such as after it expired.
            if !any {
                sync.host_heads
                    .insert((head.channel, head.device), head.seq);
            }
        }
        let mut envelopes = Vec::new();
        let mut statement = self.c().prepare(
            "SELECT envelope, bytes, picture FROM unsent WHERE grp = ?1
             UNION SELECT envelope, bytes, picture FROM held WHERE grp = ?1",
        )?;
        let rows = statement.query_map(params![self.group()], |r| {
            Ok((
                r.get::<_, [u8; 16]>(0)?,
                r.get::<_, Vec<u8>>(1)?,
                r.get::<_, Option<Hash>>(2)?,
            ))
        })?;
        for row in rows {
            let (id, bytes, picture) = row?;
            if sync.host_holding.contains(&id)
                || sync.full.contains(&id)
                || self.uploading(picture)?
            {
                continue;
            }
            if size >= BATCH || envelopes.len() >= BATCH_ITEMS {
                break;
            }
            size += bytes.len();
            envelopes.push(crypto::decode::<Envelope>(&bytes, BATCH)?);
        }
        Ok(
            (!messages.is_empty() || !envelopes.is_empty()).then_some(Ask::Push {
                messages,
                envelopes,
            }),
        )
    }

    fn next_download(&self, sync: &mut Sync, wanted: &[Hash]) -> anyhow::Result<Option<Ask>> {
        let mut next = None;
        for id in wanted {
            if !sync.missing.contains(id) && !self.has_blob(id)? {
                next = Some(*id);
                break;
            }
        }
        let Some(id) = next else {
            return Ok(None);
        };
        let have: i64 = self
            .c()
            .query_row(
                "SELECT length(data) FROM partial WHERE grp = ?1 AND id = ?2",
                params![self.group(), id],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(0);
        Ok(Some(Ask::BlobGet {
            id,
            offset: u32::try_from(have)?,
        }))
    }

    /// The host answered. Messages of ours that were waiting can be signed once
    /// `sync.ready()`: call `flush` afterwards.
    pub fn answered(&self, sync: &mut Sync, answer: Answer) -> anyhow::Result<Changes> {
        sync.busy = false;
        let mut changes = Changes::default();
        match answer {
            Answer::Batch {
                messages,
                envelopes,
                copies,
                receipts,
                heads,
                holding,
                wanted,
                more,
            } => {
                for head in &heads {
                    // A head ahead of ours means we have forgotten messages we
                    // sent; carry on after them.
                    if head.device == self.me.device_id() {
                        self.set_head(head)?;
                    }
                    let known = sync
                        .host_heads
                        .entry((head.channel, head.device))
                        .or_default();
                    *known = (*known).max(head.seq);
                }
                sync.host_holding.extend(holding.into_iter().take(NAMED));
                for message in &messages {
                    self.apply_channel(message, &mut changes)?;
                }
                for envelope in &envelopes {
                    if self.apply_envelope(envelope, &mut changes)? {
                        let receipt = Receipt::new(self.me, &self.group(), envelope.id);
                        // To pass on to a later host, too.
                        self.keep_receipt(&receipt)?;
                        if !sync.acks.iter().any(|a| a.0.envelope == envelope.id) {
                            sync.acks.push((receipt, envelope.blobs.clone()));
                        }
                    }
                }
                for envelope in &copies {
                    sync.host_holding.insert(envelope.id);
                    self.keep_copy(envelope)?;
                }
                for receipt in &receipts {
                    self.receipted(receipt, &mut changes)?;
                }
                // Pictures of copies we no longer hold.
                self.drop_waiting()?;
                // What we know was delivered and the host still holds.
                for receipt in self.receipts_for(&sync.host_holding)? {
                    if !sync.acks.iter().any(|a| a.0.envelope == receipt.envelope) {
                        sync.host_holding.remove(&receipt.envelope);
                        sync.acks.push((receipt, Vec::new()));
                    }
                }
                self.give(&wanted)?;
                sync.ready = true;
                sync.pull_due |= more;
            }
            Answer::Stored {
                messages,
                envelopes,
                full,
            } => {
                for id in messages {
                    let header: Option<(ChannelId, DeviceId, i64)> = self
                        .c()
                        .query_row(
                            "SELECT channel, device, seq FROM wire WHERE grp = ?1 AND id = ?2",
                            params![self.group(), id],
                            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                        )
                        .optional()?;
                    if let Some((channel, device, seq)) = header {
                        let known = sync.host_heads.entry((channel, device)).or_default();
                        *known = (*known).max(u64::try_from(seq).unwrap_or(0));
                    }
                    self.mark_stored(
                        "SELECT row FROM message WHERE grp = ?1 AND id = ?2 AND state IN (1, 2)",
                        &id,
                        Delivery::Sent,
                        &mut changes,
                    )?;
                }
                for id in envelopes {
                    sync.host_holding.insert(id);
                    self.mark_stored(
                        "SELECT message FROM unsent WHERE grp = ?1 AND envelope = ?2",
                        &id,
                        Delivery::Sent,
                        &mut changes,
                    )?;
                }
                for id in full {
                    sync.full.insert(id);
                    self.mark_stored(
                        "SELECT message FROM unsent WHERE grp = ?1 AND envelope = ?2",
                        &id,
                        Delivery::HostFull,
                        &mut changes,
                    )?;
                }
            }
            Answer::Done => {}
            Answer::Blob {
                id,
                offset,
                total,
                data,
            } => self.downloaded(sync, id, offset, total, &data, &mut changes)?,
            Answer::BlobStored { id, next, full } => {
                let total: Option<i64> = self
                    .c()
                    .query_row(
                        "SELECT length(data) FROM blob WHERE grp = ?1 AND id = ?2",
                        params![self.group(), id],
                        |r| r.get(0),
                    )
                    .optional()?;
                if full {
                    sync.full_pictures.insert(id);
                    sync.offsets.remove(&id);
                    let rows: Vec<i64> = self
                        .c()
                        .prepare("SELECT message FROM unsent WHERE grp = ?1 AND picture = ?2")?
                        .query_map(params![self.group(), id], |r| r.get(0))?
                        .collect::<Result<_, _>>()?;
                    for row in rows {
                        self.set_delivery(row, Delivery::HostFull, &mut changes)?;
                    }
                } else if total.is_none_or(|t| i64::from(next) >= t) {
                    sync.offsets.remove(&id);
                    self.c().execute(
                        "DELETE FROM upload WHERE grp = ?1 AND id = ?2",
                        params![self.group(), id],
                    )?;
                } else {
                    sync.offsets.insert(id, next);
                }
            }
        }
        Ok(changes)
    }

    fn mark_stored(
        &self,
        query: &str,
        id: &[u8],
        state: Delivery,
        changes: &mut Changes,
    ) -> anyhow::Result<()> {
        let rows: Vec<i64> = self
            .c()
            .prepare(query)?
            .query_map(params![self.group(), id], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for row in rows {
            self.set_delivery(row, state, changes)?;
        }
        Ok(())
    }

    /// A recipient says an envelope arrived: drop our copy, and if it was ours,
    /// say so to the person.
    fn receipted(&self, receipt: &Receipt, changes: &mut Changes) -> anyhow::Result<()> {
        let found: Option<(PersonId, Option<i64>)> = self
            .c()
            .query_row(
                "SELECT recipient, message FROM unsent WHERE grp = ?1 AND envelope = ?2
                 UNION ALL
                 SELECT recipient, NULL FROM held WHERE grp = ?1 AND envelope = ?2 LIMIT 1",
                params![self.group(), receipt.envelope],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((recipient, row)) = found else {
            return Ok(());
        };
        if receipt.verify(self.log, &recipient).is_err() {
            return Ok(());
        }
        self.keep_receipt(receipt)?;
        let pictures: Vec<Hash> = self
            .c()
            .prepare(
                "SELECT picture FROM held WHERE grp = ?1 AND envelope = ?2
                 AND picture IS NOT NULL",
            )?
            .query_map(params![self.group(), receipt.envelope], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for table in ["unsent", "held"] {
            self.c().execute(
                &format!("DELETE FROM {table} WHERE grp = ?1 AND envelope = ?2"),
                params![self.group(), receipt.envelope],
            )?;
        }
        // No longer to be fetched, if only a copy showed it.
        for picture in pictures {
            self.c().execute(
                "DELETE FROM wanted WHERE grp = ?1 AND id = ?2 AND id NOT IN
                 (SELECT picture FROM held WHERE grp = ?1 AND picture IS NOT NULL
                  UNION SELECT picture FROM message WHERE grp = ?1 AND picture IS NOT NULL)",
                params![self.group(), picture],
            )?;
        }
        if let Some(row) = row {
            let left: i64 = self.c().query_row(
                "SELECT count(*) FROM unsent WHERE grp = ?1 AND message = ?2",
                params![self.group(), row],
                |r| r.get(0),
            )?;
            if left == 0 {
                self.set_delivery(row, Delivery::Delivered, changes)?;
            }
        }
        Ok(())
    }

    fn keep_receipt(&self, receipt: &Receipt) -> anyhow::Result<()> {
        self.c().execute(
            "INSERT OR IGNORE INTO receipt(grp, envelope, owner, bytes) VALUES (?1, ?2, ?3, ?4)",
            params![
                self.group(),
                receipt.envelope,
                // When it was kept.
                stamp(self.now).to_be_bytes(),
                crypto::encode(receipt)
            ],
        )?;
        Ok(())
    }

    pub(crate) fn expire_receipts(&self) -> anyhow::Result<()> {
        let cutoff = stamp(self.now.saturating_sub(RECEIPT_MS));
        self.c().execute(
            "DELETE FROM receipt WHERE grp = ?1 AND owner < ?2",
            params![self.group(), cutoff.to_be_bytes()],
        )?;
        Ok(())
    }

    fn receipts_for(&self, envelopes: &HashSet<[u8; 16]>) -> anyhow::Result<Vec<Receipt>> {
        let mut found = Vec::new();
        let mut statement = self
            .c()
            .prepare("SELECT bytes FROM receipt WHERE grp = ?1 AND envelope = ?2")?;
        for id in envelopes {
            if found.len() >= IDS {
                break;
            }
            let bytes: Option<Vec<u8>> = statement
                .query_row(params![self.group(), id], |r| r.get(0))
                .optional()?;
            if let Some(bytes) = bytes {
                found.push(crypto::decode::<Receipt>(&bytes, 256)?);
            }
        }
        Ok(found)
    }

    /// Member: keep an envelope for someone else, room permitting (CHT-14).
    fn keep_copy(&self, envelope: &Envelope) -> anyhow::Result<()> {
        let state = self.log.state();
        if envelope.check().is_err()
            || envelope.to == self.me.person_id()
            || !state.members.contains_key(&envelope.to)
        {
            return Ok(());
        }
        let bytes = crypto::encode(envelope);
        let delivered: bool = self.c().query_row(
            "SELECT count(*) > 0 FROM receipt WHERE grp = ?1 AND envelope = ?2",
            params![self.group(), envelope.id],
            |r| r.get(0),
        )?;
        if delivered || !self.room_for(bytes.len(), self.held_limit()?)? {
            return Ok(());
        }
        let picture = envelope.blobs.first().copied();
        self.hold(&envelope.id, &envelope.to, &bytes, picture)?;
        if let Some(picture) = picture {
            if !self.has_blob(&picture)? {
                self.c().execute(
                    "INSERT OR IGNORE INTO wanted(grp, id) VALUES (?1, ?2)",
                    params![self.group(), picture],
                )?;
            }
        }
        Ok(())
    }

    /// Member: send the host the pictures it lacks and we have.
    fn give(&self, wanted: &[Hash]) -> anyhow::Result<()> {
        for id in wanted.iter().take(NAMED) {
            self.c().execute(
                "INSERT OR IGNORE INTO upload(grp, id, waiting)
                 SELECT grp, id, EXISTS(
                     SELECT 1 FROM unsent WHERE grp = ?1 AND picture = ?2
                     UNION ALL SELECT 1 FROM held WHERE grp = ?1 AND picture = ?2)
                 FROM blob WHERE grp = ?1 AND id = ?2",
                params![self.group(), id],
            )?;
        }
        Ok(())
    }

    /// Host: pictures that something here shows and that we do not have.
    fn lacking(&self) -> anyhow::Result<Vec<Hash>> {
        Ok(self
            .c()
            .prepare(
                "SELECT picture FROM wire WHERE grp = ?1 AND picture IS NOT NULL
                 UNION SELECT picture FROM held WHERE grp = ?1 AND picture IS NOT NULL
                 UNION SELECT id FROM wanted WHERE grp = ?1
                 EXCEPT SELECT id FROM blob WHERE grp = ?1
                 LIMIT ?2",
            )?
            .query_map(params![self.group(), NAMED as i64], |r| r.get(0))?
            .collect::<Result<_, _>>()?)
    }

    fn downloaded(
        &self,
        sync: &mut Sync,
        id: Hash,
        offset: u32,
        total: u32,
        data: &[u8],
        changes: &mut Changes,
    ) -> anyhow::Result<()> {
        let mut have = self.partial(&id)?;
        if data.is_empty() || total as usize > MAX_BLOB || offset as usize != have.len() {
            sync.missing.insert(id);
            return Ok(());
        }
        // A picture of a copy is held for someone, and counts as that (CHT-14).
        let waiting: bool = self.c().query_row(
            "SELECT EXISTS(SELECT 1 FROM held WHERE grp = ?1 AND picture = ?2)
             AND NOT EXISTS(SELECT 1 FROM message WHERE grp = ?1 AND picture = ?2)",
            params![self.group(), id],
            |r| r.get(0),
        )?;
        if offset == 0 && waiting && !self.room_for(total as usize, self.held_limit()?)? {
            // Without its picture the copy is no use: let others carry it.
            self.c().execute(
                "DELETE FROM held WHERE grp = ?1 AND picture = ?2",
                params![self.group(), id],
            )?;
            self.c().execute(
                "DELETE FROM wanted WHERE grp = ?1 AND id = ?2",
                params![self.group(), id],
            )?;
            sync.missing.insert(id);
            return Ok(());
        }
        have.extend_from_slice(data);
        if have.len() < total as usize {
            return self.keep_partial(&id, &have, waiting);
        }
        self.c().execute(
            "DELETE FROM partial WHERE grp = ?1 AND id = ?2",
            params![self.group(), id],
        )?;
        if have.len() == total as usize && history::blob_id(&have) == id {
            self.save_blob(&id, &have, waiting)?;
            self.c().execute(
                "DELETE FROM wanted WHERE grp = ?1 AND id = ?2",
                params![self.group(), id],
            )?;
            changes.pictures.push(id);
        } else {
            sync.missing.insert(id);
        }
        Ok(())
    }

    fn partial(&self, id: &Hash) -> anyhow::Result<Vec<u8>> {
        Ok(self
            .c()
            .query_row(
                "SELECT data FROM partial WHERE grp = ?1 AND id = ?2",
                params![self.group(), id],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or_default())
    }

    fn keep_partial(&self, id: &Hash, data: &[u8], waiting: bool) -> anyhow::Result<()> {
        self.c().execute(
            "INSERT INTO partial(grp, id, data, waiting) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(grp, id) DO UPDATE SET data = ?3",
            params![self.group(), id, data, waiting],
        )?;
        Ok(())
    }

    /// CHT-14: how many bytes this PC holds for people who are away, in all its
    /// groups.
    pub fn held_bytes(&self) -> anyhow::Result<u64> {
        let total: i64 = self.c().query_row(
            "SELECT (SELECT coalesce(sum(size), 0) FROM held)
                  + (SELECT coalesce(sum(length(data)), 0) FROM blob WHERE waiting)
                  + (SELECT coalesce(sum(length(data)), 0) FROM partial WHERE waiting)",
            [],
            |r| r.get(0),
        )?;
        Ok(u64::try_from(total).unwrap_or(0))
    }

    fn room_for(&self, more: usize, limit: u64) -> anyhow::Result<bool> {
        Ok(self.held_bytes()?.saturating_add(more as u64) <= limit)
    }

    /// Host: put our own envelopes where the others' are, room permitting.
    pub(crate) fn hold_own(&self, changes: &mut Changes) -> anyhow::Result<()> {
        let limit = self.held_limit()?;
        type Unheld = ([u8; 16], PersonId, Vec<u8>, Option<Hash>, i64);
        let waiting: Vec<Unheld> = self
            .c()
            .prepare(
                "SELECT envelope, recipient, bytes, picture, message FROM unsent
                 WHERE grp = ?1 AND envelope NOT IN (SELECT envelope FROM held WHERE grp = ?1)
                 ORDER BY rowid",
            )?
            .query_map(params![self.group()], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?
            .collect::<Result<_, _>>()?;
        for (envelope, recipient, bytes, picture, row) in waiting {
            if !self.room_for(bytes.len(), limit)? {
                self.set_delivery(row, Delivery::HostFull, changes)?;
                continue;
            }
            self.hold(&envelope, &recipient, &bytes, picture)?;
            self.set_delivery(row, Delivery::Sent, changes)?;
        }
        Ok(())
    }

    fn hold(
        &self,
        envelope: &[u8; 16],
        recipient: &PersonId,
        bytes: &[u8],
        picture: Option<Hash>,
    ) -> anyhow::Result<()> {
        self.c().execute(
            "INSERT OR IGNORE INTO held(grp, envelope, recipient, bytes, size, picture)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                self.group(),
                envelope,
                recipient,
                bytes,
                i64::try_from(bytes.len())?,
                picture
            ],
        )?;
        Ok(())
    }

    /// Host: answer one member. The last value says whether others have
    /// something new to fetch.
    pub fn serve(
        &self,
        person: PersonId,
        device: DeviceId,
        ask: Ask,
    ) -> anyhow::Result<(Answer, Changes, bool)> {
        let mut changes = Changes::default();
        let mut news = false;
        let answer = match ask {
            Ask::Pull { heads, holding } => self.batch(&person, &device, &heads, &holding)?,
            Ask::Push {
                messages,
                envelopes,
            } => {
                let mut stored = Vec::new();
                for message in messages.iter().take(BATCH_ITEMS) {
                    // Anyone may pass on another's message: it is signed by its
                    // writer (CHT-3).
                    if let Ok(header) = message.header() {
                        if self.apply_channel(message, &mut changes)? {
                            self.pictures_shown(&header.blobs)?;
                            news = true;
                        }
                    }
                    // Refused ones are not asked for again.
                    stored.push(message.id());
                }
                let mut taken = Vec::new();
                let mut full = Vec::new();
                let limit = self.held_limit()?;
                let state = self.log.state();
                for envelope in envelopes.iter().take(BATCH_ITEMS) {
                    let fine = envelope.check().is_ok()
                        && state.members.contains_key(&envelope.to)
                        // Not one that already arrived.
                        && self.receipts_for(&HashSet::from([envelope.id]))?.is_empty();
                    // Kept or refused for lack of room, its pictures have been
                    // accounted for.
                    if fine {
                        self.pictures_shown(&envelope.blobs)?;
                    }
                    if fine && envelope.to == self.me.person_id() {
                        if self.apply_envelope(envelope, &mut changes)? {
                            for picture in &envelope.blobs {
                                // Ours to keep now, not held for someone.
                                self.c().execute(
                                    "UPDATE blob SET waiting = 0 WHERE grp = ?1 AND id = ?2",
                                    params![self.group(), picture],
                                )?;
                            }
                            self.keep_receipt(&Receipt::new(self.me, &self.group(), envelope.id))?;
                        }
                    } else if fine {
                        let bytes = crypto::encode(envelope);
                        if !self.room_for(bytes.len(), limit)? {
                            full.push(envelope.id);
                            continue;
                        }
                        self.hold(
                            &envelope.id,
                            &envelope.to,
                            &bytes,
                            envelope.blobs.first().copied(),
                        )?;
                        news = true;
                    }
                    taken.push(envelope.id);
                }
                // A receipt for the sender to collect counts as news too.
                news |= !taken.is_empty();
                Answer::Stored {
                    messages: stored,
                    envelopes: taken,
                    full,
                }
            }
            Ask::Ack(receipts) => {
                for receipt in receipts.iter().take(IDS) {
                    news |= self.delivered(receipt, &mut changes)?;
                }
                if news {
                    // There is room for what had to wait.
                    self.hold_own(&mut changes)?;
                    self.drop_waiting()?;
                }
                Answer::Done
            }
            Ask::BlobGet { id, offset } => self.chunk(id, offset)?,
            Ask::BlobPut {
                id,
                offset,
                total,
                waiting,
                data,
            } => {
                let (next, full) = self.take_chunk(id, offset, total, waiting, &data)?;
                // Others may have been waiting for it.
                news |= self.has_blob(&id)?;
                Answer::BlobStored { id, next, full }
            }
        };
        Ok((answer, changes, news))
    }

    /// Host: a recipient's receipt, whoever brought it.
    fn delivered(&self, receipt: &Receipt, changes: &mut Changes) -> anyhow::Result<bool> {
        let before: i64 = self.c().query_row(
            "SELECT (SELECT count(*) FROM held WHERE grp = ?1 AND envelope = ?2)
                  + (SELECT count(*) FROM unsent WHERE grp = ?1 AND envelope = ?2)",
            params![self.group(), receipt.envelope],
            |r| r.get(0),
        )?;
        self.receipted(receipt, changes)?;
        Ok(before > 0)
    }

    /// Forget pictures that were only waiting and no longer are.
    fn drop_waiting(&self) -> anyhow::Result<()> {
        self.c().execute(
            "DELETE FROM blob WHERE grp = ?1 AND waiting AND fresh < ?2 AND id NOT IN
             (SELECT picture FROM held WHERE grp = ?1 AND picture IS NOT NULL
              UNION SELECT picture FROM unsent WHERE grp = ?1 AND picture IS NOT NULL
              UNION SELECT picture FROM message WHERE grp = ?1 AND picture IS NOT NULL)",
            params![self.group(), self.stale()],
        )?;
        self.c().execute(
            "DELETE FROM upload WHERE grp = ?1 AND id NOT IN
             (SELECT id FROM blob WHERE grp = ?1)",
            params![self.group()],
        )?;
        Ok(())
    }

    fn batch(
        &self,
        person: &PersonId,
        device: &DeviceId,
        heads: &[Head],
        holding: &[[u8; 16]],
    ) -> anyhow::Result<Answer> {
        let theirs: HashMap<(ChannelId, DeviceId), u64> = heads
            .iter()
            .map(|h| ((h.channel, h.device), h.seq))
            .collect();
        let theirs_hold: HashSet<[u8; 16]> = holding.iter().take(NAMED).copied().collect();
        let state = self.log.state();
        let mine = self.heads()?;
        let mut size = 0;
        let mut messages = Vec::new();
        let mut envelopes = Vec::new();
        let mut copies = Vec::new();
        let mut more = false;
        // Stickers and pictures of people first, and channels before the rest.
        for head in &mine {
            let beyond = theirs
                .get(&(head.channel, head.device))
                .copied()
                .unwrap_or(0);
            if head.seq <= beyond || !state.has_channel(&head.channel) {
                continue;
            }
            let mut statement = self.c().prepare(
                "SELECT key, bytes FROM wire WHERE grp = ?1 AND channel = ?2 AND device = ?3
                 AND seq > ?4 ORDER BY seq",
            )?;
            let rows = statement.query_map(
                params![self.group(), head.channel, head.device, stamp(beyond)],
                |r| Ok((r.get::<_, KeyId>(0)?, r.get::<_, Vec<u8>>(1)?)),
            )?;
            for row in rows {
                let (key, bytes) = row?;
                // A newcomer without the history is not sent what they cannot
                // read.
                if !self.log.was_given(device, &key) {
                    continue;
                }
                if size >= BATCH || messages.len() >= BATCH_ITEMS {
                    more = true;
                    break;
                }
                size += bytes.len();
                messages.push(crypto::decode::<ChannelMessage>(&bytes, BATCH)?);
            }
        }
        // Their own envelopes first, then copies of others' to carry (CHT-13).
        let mut statement = self.c().prepare(
            "SELECT envelope, recipient, bytes FROM held WHERE grp = ?1
             ORDER BY recipient != ?2, rowid",
        )?;
        let rows = statement.query_map(params![self.group(), person], |r| {
            Ok((
                r.get::<_, [u8; 16]>(0)?,
                r.get::<_, PersonId>(1)?,
                r.get::<_, Vec<u8>>(2)?,
            ))
        })?;
        let mut held = Vec::new();
        for row in rows {
            let (id, recipient, bytes) = row?;
            held.push(id);
            let mine = recipient == *person;
            if !mine && theirs_hold.contains(&id) {
                continue;
            }
            if size >= BATCH || envelopes.len() + copies.len() >= BATCH_ITEMS {
                // Copies that do not fit come another time, without asking at
                // once: a member with no room would ask for ever.
                more |= mine;
                continue;
            }
            size += bytes.len();
            let envelope = crypto::decode::<Envelope>(&bytes, BATCH)?;
            if mine {
                envelopes.push(envelope);
            } else {
                copies.push(envelope);
            }
        }
        held.truncate(NAMED);
        Ok(Answer::Batch {
            messages,
            envelopes,
            copies,
            receipts: self.receipts_for(&theirs_hold)?,
            heads: mine,
            holding: held,
            wanted: self.lacking()?,
            more,
        })
    }

    fn chunk(&self, id: Hash, offset: u32) -> anyhow::Result<Answer> {
        let data: Vec<u8> = self
            .c()
            .query_row(
                "SELECT data FROM blob WHERE grp = ?1 AND id = ?2",
                params![self.group(), id],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or_default();
        let start = (offset as usize).min(data.len());
        let end = (start + CHUNK).min(data.len());
        Ok(Answer::Blob {
            id,
            offset,
            total: u32::try_from(data.len())?,
            data: data[start..end].to_vec(),
        })
    }

    /// Host: the next piece of a picture. Returns where to carry on, and
    /// whether there is no room.
    fn take_chunk(
        &self,
        id: Hash,
        offset: u32,
        total: u32,
        waiting: bool,
        data: &[u8],
    ) -> anyhow::Result<(u32, bool)> {
        if self.has_blob(&id)? {
            return Ok((total, false));
        }
        // Treated as arrived, so that it is not sent again.
        let drop = Ok((total, false));
        if total as usize > MAX_BLOB || data.is_empty() || data.len() > CHUNK {
            return drop;
        }
        let mut have = self.partial(&id)?;
        if offset as usize != have.len() {
            return Ok((u32::try_from(have.len())?, false));
        }
        if offset == 0 && waiting && !self.room_for(total as usize, self.held_limit()?)? {
            return Ok((0, true));
        }
        // Checked for every chunk, so that many uploads begun and not finished
        // cannot add up to more either.
        if self.fresh_bytes()? + data.len() as u64 > MAX_FRESH {
            return Ok((0, true));
        }
        have.extend_from_slice(data);
        if have.len() < total as usize {
            self.keep_partial(&id, &have, waiting)?;
            self.c().execute(
                "UPDATE partial SET fresh = ?3 WHERE grp = ?1 AND id = ?2",
                params![self.group(), id, stamp(self.now)],
            )?;
            return Ok((u32::try_from(have.len())?, false));
        }
        self.c().execute(
            "DELETE FROM partial WHERE grp = ?1 AND id = ?2",
            params![self.group(), id],
        )?;
        if have.len() == total as usize && history::blob_id(&have) == id {
            self.save_blob(&id, &have, waiting)?;
            let shown: bool = self.c().query_row(
                "SELECT count(*) > 0 FROM (SELECT 1 FROM wire WHERE grp = ?1 AND picture = ?2
                 UNION ALL SELECT 1 FROM held WHERE grp = ?1 AND picture = ?2)",
                params![self.group(), id],
                |r| r.get(0),
            )?;
            self.c().execute(
                "UPDATE blob SET fresh = ?3 WHERE grp = ?1 AND id = ?2",
                params![self.group(), id, if shown { 0 } else { stamp(self.now) }],
            )?;
            self.c().execute(
                "DELETE FROM wanted WHERE grp = ?1 AND id = ?2",
                params![self.group(), id],
            )?;
        }
        drop
    }

    fn fresh_bytes(&self) -> anyhow::Result<u64> {
        let total: i64 = self.c().query_row(
            "SELECT (SELECT coalesce(sum(length(data)), 0) FROM blob WHERE grp = ?1 AND fresh > 0)
                  + (SELECT coalesce(sum(length(data)), 0) FROM partial WHERE grp = ?1 AND fresh > 0)",
            params![self.group()],
            |r| r.get(0),
        )?;
        Ok(u64::try_from(total).unwrap_or(0))
    }
}
