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
/// Receipts, and IDs, sent at once.
const IDS: usize = 200;

/// A member's side of one connection to the host.
#[derive(Default)]
pub struct Sync {
    /// A question is on its way.
    busy: bool,
    /// The first answer is in, so what is ahead of us is known.
    ready: bool,
    pull_due: bool,
    /// The newest of our messages the host has, by channel.
    host_heads: HashMap<ChannelId, u64>,
    /// Each with the pictures that must be here before it is sent: once it is,
    /// the host forgets them.
    acks: Vec<(Receipt, Vec<Hash>)>,
    seen: Vec<[u8; 16]>,
    /// Envelopes the host has taken on this connection.
    pushed: HashSet<[u8; 16]>,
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
        if !sync.seen.is_empty() {
            let count = sync.seen.len().min(IDS);
            return Ok(Some(Ask::Seen(sync.seen.drain(..count).collect())));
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
        Ok(Ask::Pull {
            heads: self.heads()?,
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

    fn next_push(&self, sync: &mut Sync) -> anyhow::Result<Option<Ask>> {
        let me = self.me.device_id();
        let mut size = 0;
        let mut messages = Vec::new();
        let channels: Vec<ChannelId> = self
            .c()
            .prepare("SELECT channel FROM head WHERE grp = ?1 AND device = ?2")?
            .query_map(params![self.group(), me], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        let state = self.log.state();
        for channel in channels.into_iter().filter(|c| state.has_channel(c)) {
            let beyond = sync.host_heads.get(&channel).copied().unwrap_or(0);
            let mut statement = self.c().prepare(
                "SELECT bytes, picture FROM wire WHERE grp = ?1 AND channel = ?2 AND device = ?3
                 AND seq > ?4 ORDER BY seq LIMIT 100",
            )?;
            let rows = statement
                .query_map(params![self.group(), channel, me, stamp(beyond)], |r| {
                    Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Option<Hash>>(1)?))
                })?;
            for row in rows {
                let (bytes, picture) = row?;
                // Nothing may overtake a message whose picture is not there.
                if self.uploading(picture)? || size >= BATCH || messages.len() >= BATCH_ITEMS {
                    break;
                }
                size += bytes.len();
                messages.push(crypto::decode::<ChannelMessage>(&bytes, BATCH)?);
            }
        }
        let mut envelopes = Vec::new();
        let mut statement = self
            .c()
            .prepare("SELECT envelope, bytes, picture FROM unsent WHERE grp = ?1 ORDER BY rowid")?;
        let rows = statement.query_map(params![self.group()], |r| {
            Ok((
                r.get::<_, [u8; 16]>(0)?,
                r.get::<_, Vec<u8>>(1)?,
                r.get::<_, Option<Hash>>(2)?,
            ))
        })?;
        for row in rows {
            let (id, bytes, picture) = row?;
            if sync.pushed.contains(&id) || sync.full.contains(&id) || self.uploading(picture)? {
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
                receipts,
                heads,
                more,
            } => {
                for head in &heads {
                    // A head ahead of ours means we have forgotten messages we
                    // sent; carry on after them.
                    if head.device == self.me.device_id() {
                        self.set_head(head)?;
                        let known = sync.host_heads.entry(head.channel).or_default();
                        *known = (*known).max(head.seq);
                    }
                }
                for message in &messages {
                    self.apply_channel(message, &mut changes)?;
                }
                for envelope in &envelopes {
                    if self.apply_envelope(envelope, &mut changes)?
                        && !sync.acks.iter().any(|a| a.0.envelope == envelope.id)
                    {
                        let receipt = Receipt::new(self.me, &self.group(), envelope.id);
                        sync.acks.push((receipt, envelope.blobs.clone()));
                    }
                }
                for receipt in &receipts {
                    self.receipted(receipt, &mut changes)?;
                    sync.seen.push(receipt.envelope);
                }
                sync.ready = true;
                sync.pull_due |= more;
            }
            Answer::Stored {
                messages,
                envelopes,
                full,
            } => {
                for id in messages {
                    let header: Option<(ChannelId, i64)> = self
                        .c()
                        .query_row(
                            "SELECT channel, seq FROM wire WHERE grp = ?1 AND id = ?2",
                            params![self.group(), id],
                            |r| Ok((r.get(0)?, r.get(1)?)),
                        )
                        .optional()?;
                    if let Some((channel, seq)) = header {
                        let known = sync.host_heads.entry(channel).or_default();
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
                    sync.pushed.insert(id);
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

    /// A recipient says one of our envelopes arrived.
    fn receipted(&self, receipt: &Receipt, changes: &mut Changes) -> anyhow::Result<()> {
        let found: Option<(PersonId, i64)> = self
            .c()
            .query_row(
                "SELECT recipient, message FROM unsent WHERE grp = ?1 AND envelope = ?2",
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
        self.c().execute(
            "DELETE FROM unsent WHERE grp = ?1 AND envelope = ?2",
            params![self.group(), receipt.envelope],
        )?;
        let left: i64 = self.c().query_row(
            "SELECT count(*) FROM unsent WHERE grp = ?1 AND message = ?2",
            params![self.group(), row],
            |r| r.get(0),
        )?;
        if left == 0 {
            self.set_delivery(row, Delivery::Delivered, changes)?;
        }
        Ok(())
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
        have.extend_from_slice(data);
        if have.len() < total as usize {
            return self.keep_partial(&id, &have, false);
        }
        self.c().execute(
            "DELETE FROM partial WHERE grp = ?1 AND id = ?2",
            params![self.group(), id],
        )?;
        if have.len() == total as usize && history::blob_id(&have) == id {
            self.save_blob(&id, &have, false)?;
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
        let me = self.me.person_id();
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
            self.hold(&envelope, &recipient, &me, &bytes, picture)?;
            self.set_delivery(row, Delivery::Sent, changes)?;
        }
        Ok(())
    }

    fn hold(
        &self,
        envelope: &[u8; 16],
        recipient: &PersonId,
        uploader: &PersonId,
        bytes: &[u8],
        picture: Option<Hash>,
    ) -> anyhow::Result<()> {
        self.c().execute(
            "INSERT OR IGNORE INTO held(grp, envelope, recipient, uploader, bytes, size, picture)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                self.group(),
                envelope,
                recipient,
                uploader,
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
            Ask::Pull { heads } => self.batch(&person, &device, &heads)?,
            Ask::Push {
                messages,
                envelopes,
            } => {
                let mut stored = Vec::new();
                for message in messages.iter().take(BATCH_ITEMS) {
                    // A member sends only what their own device wrote.
                    if let Ok(header) = message.header() {
                        if header.device == device && self.apply_channel(message, &mut changes)? {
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
                    let fine = envelope.check().is_ok() && state.members.contains_key(&envelope.to);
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
                            let receipt = Receipt::new(self.me, &self.group(), envelope.id);
                            self.keep_receipt(&person, &receipt)?;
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
                            &person,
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
                    news |= self.delivered(&person, receipt, &mut changes)?;
                }
                if news {
                    // There is room for what had to wait.
                    self.hold_own(&mut changes)?;
                    self.drop_waiting()?;
                }
                Answer::Done
            }
            Ask::Seen(envelopes) => {
                for envelope in envelopes.iter().take(IDS) {
                    self.c().execute(
                        "DELETE FROM receipt WHERE grp = ?1 AND envelope = ?2 AND owner = ?3",
                        params![self.group(), envelope, person],
                    )?;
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
                Answer::BlobStored { id, next, full }
            }
        };
        Ok((answer, changes, news))
    }

    fn keep_receipt(&self, owner: &PersonId, receipt: &Receipt) -> anyhow::Result<()> {
        self.c().execute(
            "INSERT OR REPLACE INTO receipt(grp, envelope, owner, bytes) VALUES (?1, ?2, ?3, ?4)",
            params![
                self.group(),
                receipt.envelope,
                owner,
                crypto::encode(receipt)
            ],
        )?;
        Ok(())
    }

    /// Host: a recipient confirms an envelope.
    fn delivered(
        &self,
        recipient: &PersonId,
        receipt: &Receipt,
        changes: &mut Changes,
    ) -> anyhow::Result<bool> {
        let uploader: Option<PersonId> = self
            .c()
            .query_row(
                "SELECT uploader FROM held WHERE grp = ?1 AND envelope = ?2 AND recipient = ?3",
                params![self.group(), receipt.envelope, recipient],
                |r| r.get(0),
            )
            .optional()?;
        let Some(uploader) = uploader else {
            return Ok(false);
        };
        if receipt.verify(self.log, recipient).is_err() {
            return Ok(false);
        }
        self.c().execute(
            "DELETE FROM held WHERE grp = ?1 AND envelope = ?2",
            params![self.group(), receipt.envelope],
        )?;
        if uploader == self.me.person_id() {
            self.receipted(receipt, changes)?;
        } else {
            self.keep_receipt(&uploader, receipt)?;
        }
        Ok(true)
    }

    /// Host: forget pictures that were only waiting and no longer are.
    fn drop_waiting(&self) -> anyhow::Result<()> {
        self.c().execute(
            "DELETE FROM blob WHERE grp = ?1 AND waiting AND fresh < ?2 AND id NOT IN
             (SELECT picture FROM held WHERE grp = ?1 AND picture IS NOT NULL)",
            params![self.group(), self.stale()],
        )?;
        Ok(())
    }

    fn batch(
        &self,
        person: &PersonId,
        device: &DeviceId,
        heads: &[Head],
    ) -> anyhow::Result<Answer> {
        let theirs: HashMap<(ChannelId, DeviceId), u64> = heads
            .iter()
            .map(|h| ((h.channel, h.device), h.seq))
            .collect();
        let state = self.log.state();
        let mine = self.heads()?;
        let mut size = 0;
        let mut messages = Vec::new();
        let mut envelopes = Vec::new();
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
        let mut statement = self
            .c()
            .prepare("SELECT bytes FROM held WHERE grp = ?1 AND recipient = ?2 ORDER BY rowid")?;
        let rows =
            statement.query_map(params![self.group(), person], |r| r.get::<_, Vec<u8>>(0))?;
        for bytes in rows {
            let bytes = bytes?;
            if size >= BATCH || envelopes.len() >= BATCH_ITEMS {
                more = true;
                break;
            }
            size += bytes.len();
            envelopes.push(crypto::decode::<Envelope>(&bytes, BATCH)?);
        }
        let receipts = self
            .c()
            .prepare("SELECT bytes FROM receipt WHERE grp = ?1 AND owner = ?2 LIMIT 200")?
            .query_map(params![self.group(), person], |r| r.get::<_, Vec<u8>>(0))?
            .map(|b| Ok(crypto::decode::<Receipt>(&b?, 256)?))
            .collect::<anyhow::Result<Vec<_>>>()?;
        Ok(Answer::Batch {
            messages,
            envelopes,
            receipts,
            heads: mine.into_iter().filter(|h| h.device == *device).collect(),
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
            self.c().execute(
                "UPDATE blob SET fresh = ?3 WHERE grp = ?1 AND id = ?2",
                params![self.group(), id, stamp(self.now)],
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
