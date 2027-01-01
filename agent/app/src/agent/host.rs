//! Who hosts (spec 04): looking for the host before becoming it, who is next,
//! taking over, two hosts at once, and moving a host that does badly.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use anyhow::{ensure, Context};
use mumo_core::identity::{DeviceId, PersonId};
use mumo_core::invite::MAX_ADDRESSES;
use mumo_core::membership::State;
use mumo_core::rendezvous::{self, Slot};
use mumo_core::wire::{self, Report, Standing, Successor, ToHost, ToMember};
use quinn::Connection;
use tokio::time::sleep;

use super::{merged, now, shut, Agent, Inbox, Message, Role, Session};
use crate::reach::{self, Other};
use crate::store::Group;
use crate::{forward, net};

/// HST-20: how long a PC that starts looks for a host before becoming one, and
/// the same for the PC that hosted last.
const LOOK: u64 = 20;
const LOOK_AGAIN: u64 = 10;
/// HST-7: after a host vanishes the first in line starts, and each later one
/// this much later than the one before.
const NOTICE: u64 = 5;
const TURN: u64 = 15;
/// How often a host tells members who is next, looks for another host, and a
/// member reports to it.
pub(super) const RANK_EVERY: Duration = Duration::from_secs(3);
const LOOK_FOR_OTHERS: Duration = Duration::from_secs(20);
pub(super) const REPORT_EVERY: Duration = Duration::from_secs(30);
/// HST-4: what "good enough" means.
const STREAM_KBIT: u32 = 70;
const TALKERS: u32 = 4;
const GOOD_DELAY_MS: u32 = 150;
const GOOD_LOSS_PERMILLE: u32 = 20;
/// HST-19: when a host is doing badly, and how seldom it moves.
const BAD_DELAY_MS: u32 = 250;
const BAD_LOSS_PERMILLE: u32 = 50;
const BAD_FOR: Duration = Duration::from_secs(120);
const DROPS_SPAN: u64 = 30 * 60;
const DROPS: usize = 3;
const BETWEEN_MOVES: u64 = 10 * 60;
const WAIT_FOR_QUIET: Duration = Duration::from_secs(60);
/// The largest copy of the voice rooms that is sent or kept (HST-11).
pub(super) const MAX_ROOMS: usize = 1024 * 1024;

/// How a group is started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum As {
    Host,
    /// Look for the host, and host if none has answered after `takeover`.
    Member {
        takeover: Option<Duration>,
    },
}

/// Where a PC stands in the list of who is next.
fn place(next: &[Successor], me: &DeviceId) -> u64 {
    next.iter()
        .position(|s| s.device == *me)
        .unwrap_or_else(|| next.len().max(1)) as u64
}

/// HST-4: whether a candidate can carry the group. What is not yet known does
/// not count against it.
fn good_enough(report: &Report, members: u32) -> bool {
    let listeners = members.saturating_sub(1);
    let need = STREAM_KBIT * listeners * listeners.clamp(1, TALKERS);
    report.upload_kbit.is_none_or(|u| u >= need)
        && report.delay_ms.is_none_or(|d| d < GOOD_DELAY_MS)
        && report.loss_permille.is_none_or(|l| l < GOOD_LOSS_PERMILLE)
}

/// HST-4: hours connected against unexpected drops, in millionths.
fn reliability(report: &Report) -> u64 {
    let hours = u64::from(report.hours);
    hours * 1_000_000 / (hours + 4 * u64::from(report.drops) + 4)
}

/// HST-4 and HST-18: the candidates, best first.
fn rank(candidates: &mut Vec<(DeviceId, Report)>, members: u32) {
    candidates.retain(|(_, r)| r.can_host);
    candidates.sort_by_key(|(device, r)| {
        (
            !good_enough(r, members),
            !r.open,
            r.on_battery,
            std::cmp::Reverse(reliability(r)),
            *device,
        )
    });
}

impl Agent {
    /// HST-3: whether this PC may host at all.
    pub(super) fn can_host(&self) -> bool {
        self.options.server.is_some() && !self.store.stats().never_host
    }

    /// HST-20: how to start a group that is stored.
    pub(super) fn opening(&self, group: &Group) -> As {
        let none = As::Member { takeover: None };
        let Some(state) = mumo_core::membership::Log::load(group.id, group.ops.clone())
            .ok()
            .map(|l| l.state())
        else {
            return none;
        };
        if !self.can_host() {
            return none;
        }
        // Nobody else could be hosting.
        if state
            .members
            .values()
            .map(|m| m.devices.len())
            .sum::<usize>()
            == 1
        {
            return As::Host;
        }
        let handoff = self.store.handoff(&group.id);
        let delay = if handoff.hosted || group.hosting {
            LOOK_AGAIN
        } else {
            LOOK + TURN * place(&handoff.next, &self.identity.device_id())
        };
        As::Member {
            takeover: Some(Duration::from_secs(delay)),
        }
    }

    /// When to host after a host has vanished (HST-7).
    pub(super) fn after_losing(&self, group: &Group) -> Option<Duration> {
        if !self.can_host() || group.ops.is_empty() {
            return None;
        }
        let next = self.store.handoff(&group.id).next;
        let turn = place(&next, &self.identity.device_id());
        Some(Duration::from_secs(NOTICE + TURN * turn))
    }

    /// Stop the group in view and start it again in another role.
    pub(super) async fn restart(&mut self, role: As) -> anyhow::Result<()> {
        let session = self.session.take().context("no group is open")?;
        let keep = session.keep;
        let group = session.group.clone();
        shut(session).await;
        let started = self.start(group.clone(), role).await;
        if started.is_err() && role == As::Host {
            // Let someone else host.
            let again = As::Member { takeover: None };
            self.start(group, again).await?;
        }
        if let Some(session) = &mut self.session {
            session.keep |= keep;
        }
        started
    }

    /// HST-8 and HST-19: stop hosting, say who does, and join them.
    async fn hand_over(&mut self, next: Vec<Successor>) -> anyhow::Result<()> {
        let session = self.session.as_mut().context("no group is open")?;
        let Role::Host(hosting) = &mut session.role else {
            return Ok(());
        };
        hosting.send_rooms();
        hosting.leave(next.clone());
        let id = session.group.id;
        let first = next.first().context("nobody to hand over to")?;
        let mut addresses = first.addresses.clone();
        addresses.extend(session.group.host_addresses.iter().copied());
        session.group.host_addresses = merged(None, addresses);
        self.store.set_host_tunnel(&id, first.tunnel.as_deref())?;
        let mut handoff = self.store.handoff(&id);
        handoff.next = next;
        handoff.hosted = false;
        self.store.set_handoff(&id, &handoff)?;
        let me = self.identity.device_id();
        let takeover = self
            .can_host()
            .then(|| Duration::from_secs(NOTICE + TURN * place(&handoff.next, &me).max(1)));
        self.restart(As::Member { takeover }).await
    }

    /// HST-5: an admin, or the host itself, moves hosting to `device`.
    pub(super) async fn move_host(&mut self, device: DeviceId) -> anyhow::Result<()> {
        let session = self.session.as_ref().context("no group is open")?;
        let Role::Host(hosting) = &session.role else {
            return Ok(());
        };
        let mut next = hosting.next.clone();
        let at = next
            .iter()
            .position(|s| s.device == device)
            .context("that PC cannot host, or is not connected")?;
        let first = next.remove(at);
        next.insert(0, first);
        self.hand_over(next).await
    }

    /// The client asked for a person's PC to host.
    pub(super) async fn move_to(&mut self, person: PersonId) -> anyhow::Result<()> {
        let me = self.identity.person_id();
        let session = self.session.as_ref().context("open a group first")?;
        let state = session.log.as_ref().context("not a member yet")?.state();
        ensure!(state.is_admin(&me), "only admins can move the host");
        let member = state.members.get(&person).context("not a member")?;
        let devices: Vec<DeviceId> = member.devices.iter().map(|d| d.device).collect();
        match &session.role {
            Role::Host(hosting) => {
                let device = hosting
                    .next
                    .iter()
                    .find(|s| devices.contains(&s.device))
                    .context("that PC cannot host, or is not connected")?
                    .device;
                self.move_host(device).await
            }
            Role::Member(joined) => {
                let (_, out) = joined.host.as_ref().context("not connected to the host")?;
                let device = *devices.first().context("they have no PC")?;
                let _ = out.try_send(wire::frame(&ToHost::MoveHost(device)));
                Ok(())
            }
        }
    }

    /// HST-8: another PC hosting this group says it is here.
    pub(super) async fn claimed(
        &mut self,
        connection: Connection,
        device: DeviceId,
        theirs: Standing,
        mut at: Successor,
    ) -> anyhow::Result<()> {
        let session = self.session.as_ref().context("no group is open")?;
        let (Role::Host(hosting), Some(log)) = (&session.role, &session.log) else {
            return Ok(());
        };
        let me = self.identity.device_id();
        let member = log.state().person_of(&device).is_some();
        let better = member && theirs.beats(&device, hosting.standing(), &me);
        // It waits for us to have read it.
        connection.close(0u8.into(), b"read");
        if !better {
            return Ok(());
        }
        at.device = device;
        at.addresses.truncate(rendezvous::MAX_ADDRESSES);
        at.tunnel = at.tunnel.filter(|t| mumo_core::invite::valid_tunnel(t));
        self.hand_over(vec![at]).await
    }

    /// HST-8: a look around found another host.
    pub(super) async fn found_other(&mut self, other: Option<Box<Other>>) -> anyhow::Result<()> {
        let me = self.identity.device_cert();
        let session = self.session.as_mut().context("no group is open")?;
        let Role::Host(hosting) = &mut session.role else {
            return Ok(());
        };
        hosting.probing = false;
        let Some(other) = other else {
            return Ok(());
        };
        let mine = hosting.standing();
        if mine.beats(&me.device, other.standing, &other.device) {
            let mut addresses = hosting.addresses.clone();
            addresses.truncate(rendezvous::MAX_ADDRESSES);
            let at = Successor {
                device: me.device,
                addresses,
                tunnel: hosting.tunnel.name.clone(),
            };
            session.tasks.spawn(other.claim(me, mine, at));
            // Ours is the record friends should find.
            hosting.advert.send_modify(|_| {});
            Ok(())
        } else {
            let at = other.at.clone();
            drop(other);
            self.hand_over(vec![at]).await
        }
    }

    /// Once a second, for each running group.
    pub(super) async fn tick(&mut self) -> anyhow::Result<()> {
        let session = self.session.as_mut().context("no group is open")?;
        match &mut session.role {
            Role::Member(joined) => {
                let due = joined.takeover.is_some_and(|at| Instant::now() >= at);
                if due && joined.host.is_none() {
                    joined.takeover = None;
                    if self.can_host() {
                        return self.restart(As::Host).await;
                    }
                }
                self.report()
            }
            Role::Host(_) => self.host_tick().await,
        }
    }

    /// Where this PC would listen if it hosted.
    fn listening(&self, group: &Group, public: Option<std::net::Ipv4Addr>) -> Vec<SocketAddr> {
        let Ok(port) = self.store.group_port(&group.id) else {
            return Vec::new();
        };
        let mut all = self.options.advertise.clone();
        for address in all.iter_mut().filter(|a| a.port() == 0) {
            address.set_port(port);
        }
        all.extend(public.map(|ip| SocketAddr::new(ip.into(), port)));
        all.extend(net::local_addresses(port));
        let mut unique = merged(None, all);
        unique.truncate(rendezvous::MAX_ADDRESSES);
        unique
    }

    /// HST-2 and HST-17: tell the host about this PC, and time an upload to it
    /// if one is due.
    pub(super) fn report(&mut self) -> anyhow::Result<()> {
        let session = self.session.as_ref().context("no group is open")?;
        let Role::Member(joined) = &session.role else {
            return Ok(());
        };
        let Some((connection, out)) = joined.host.clone() else {
            return Ok(());
        };
        if joined.certificate.is_none()
            || joined.reported.is_some_and(|t| t.elapsed() < REPORT_EVERY)
        {
            return Ok(());
        }
        let stats = self.store.stats();
        let path = connection.stats().path;
        let (lost, sent) = joined.traffic;
        let packets = path.sent_packets.saturating_sub(sent);
        let loss = (packets >= 100).then(|| {
            u32::try_from(path.lost_packets.saturating_sub(lost) * 1000 / packets).unwrap_or(1000)
        });
        let report = Report {
            can_host: self.can_host(),
            addresses: self.listening(&session.group, joined.public),
            open: stats.reached || self.store.tunnel_wanted(&session.group.id),
            on_battery: on_battery(),
            upload_kbit: stats.upload_kbit(),
            hours: stats.hours(),
            drops: stats.drops(),
            delay_ms: u32::try_from(connection.rtt().as_millis()).ok(),
            loss_permille: loss,
        };
        let _ = out.try_send(wire::frame(&ToHost::Report(report)));

        let day = 24 * 60 * 60;
        let test = joined.online >= 3
            && !self.options.local_only
            && !stats.no_tests
            && stats.set_upload_kbit.is_none()
            && stats
                .friend_upload
                .is_none_or(|(at, _)| now().as_secs() >= at + day)
            && joined.timing.is_none()
            && forward::quiet_for(30);
        let timing = test.then(|| {
            let bytes = vec![0; 1_000_000];
            let length = bytes.len();
            let _ = out.try_send(wire::frame(&ToHost::Probe(bytes)));
            (Instant::now(), length)
        });
        if let Some(Session {
            role: Role::Member(joined),
            ..
        }) = &mut self.session
        {
            joined.reported = Some(Instant::now());
            joined.traffic = (path.lost_packets, path.sent_packets);
            joined.timing = joined.timing.or(timing);
        }
        Ok(())
    }

    /// HST-17: the host has all the bytes.
    pub(super) fn timed(&mut self, received: u32) -> anyhow::Result<()> {
        let session = self.session.as_mut().context("no group is open")?;
        let Role::Member(joined) = &mut session.role else {
            return Ok(());
        };
        let (Some((start, length)), Some((connection, _))) = (joined.timing.take(), &joined.host)
        else {
            return Ok(());
        };
        if received as usize != length {
            return Ok(());
        }
        let time = start.elapsed().saturating_sub(connection.rtt()).as_millis();
        let kbit = u32::try_from(length as u128 * 8 / time.max(1)).unwrap_or(u32::MAX);
        let mut stats = self.store.stats();
        stats.friend_upload = Some((now().as_secs(), kbit));
        self.store.save_stats(&stats)
    }

    /// HST-18: who is next, from what members reported.
    fn successors(&self, state: &State) -> Vec<Successor> {
        let Some(Session {
            role: Role::Host(hosting),
            ..
        }) = &self.session
        else {
            return Vec::new();
        };
        let members = u32::try_from(state.members.len()).unwrap_or(u32::MAX);
        let peers: Vec<_> = hosting
            .peers
            .values()
            .filter(|p| p.pending.is_none())
            .filter_map(|p| Some((p, p.report.as_ref()?)))
            .collect();
        let mut candidates: Vec<(DeviceId, Report)> = peers
            .iter()
            .map(|(p, r)| (p.device.device, (*r).clone()))
            .collect();
        rank(&mut candidates, members);
        candidates
            .into_iter()
            .filter_map(|(device, report)| {
                let (peer, _) = peers.iter().find(|(p, _)| p.device.device == device)?;
                let mut addresses = report.addresses;
                // Also where we see them, on the port they would use.
                let seen = peer.connection.remote_address().ip().to_canonical();
                if let Some(port) = addresses.first().map(SocketAddr::port) {
                    addresses.insert(0, SocketAddr::new(seen, port));
                }
                let mut addresses = merged(None, addresses);
                addresses.truncate(rendezvous::MAX_ADDRESSES);
                Some(Successor {
                    device,
                    addresses,
                    tunnel: None,
                })
            })
            .collect()
    }

    async fn host_tick(&mut self) -> anyhow::Result<()> {
        let session = self.session.as_ref().context("no group is open")?;
        let (Role::Host(hosting), Some(log)) = (&session.role, &session.log) else {
            return Ok(());
        };
        if hosting.ranked.elapsed() < RANK_EVERY {
            return Ok(());
        }
        let state = log.state();
        let id = session.group.id;
        let next = self.successors(&state);
        let online = hosting.standing().connected + 1;
        let invites: Vec<([u8; 16], u64)> = session
            .group
            .invites
            .iter()
            .filter(|i| i.expires > now().as_secs() && i.used_by.is_none())
            .map(|i| (i.secret, i.expires))
            .collect();
        let message = ToMember::Next {
            list: next.clone(),
            invites,
            online,
        };
        let others = state.members.len() > online as usize;
        let look = others && !hosting.probing && hosting.probed.elapsed() >= LOOK_FOR_OTHERS;
        // HST-3: told not to host while hosting, hand over as soon as anyone can.
        let move_to = if self.can_host() {
            self.doing_badly(&state, &next)?
        } else {
            next.first().map(|s| s.device)
        };

        let lookup = self.lookup.clone();
        let lan = self.lan.clone();
        let sender = self.inbox.clone();
        let session = self.session.as_mut().context("no group is open")?;
        let (Role::Host(hosting), Some(log)) = (&mut session.role, &session.log) else {
            return Ok(());
        };
        hosting.ranked = Instant::now();
        let frame = wire::frame(&message);
        if frame != hosting.sent_next {
            for peer in hosting.peers.values().filter(|p| p.pending.is_none()) {
                peer.send(&message);
            }
            hosting.sent_next = frame;
        }
        if next != hosting.next {
            // Where to look for them if we are the one who goes (HST-20).
            let mut handoff = self.store.handoff(&id);
            handoff.next.clone_from(&next);
            self.store.set_handoff(&id, &handoff)?;
        }
        hosting.next = next;
        hosting.send_rooms();
        if look {
            hosting.probing = true;
            hosting.probed = Instant::now();
            let me = self.identity.device_id();
            let hosts: Vec<DeviceId> = state
                .members
                .values()
                .flat_map(|m| m.devices.iter().map(|d| d.device))
                .filter(|d| *d != me)
                .collect();
            let mut places = self.store.handoff(&id).next;
            places.retain(|s| s.device != me);
            places.extend(hosting.next.iter().cloned());
            // Where hosts before us were.
            places.push(Successor {
                device: [0; 32],
                addresses: session
                    .group
                    .host_addresses
                    .iter()
                    .copied()
                    .take(MAX_ADDRESSES)
                    .collect(),
                tunnel: self.store.host_tunnel(&id),
            });
            let key = log.current_key(&self.identity);
            // Another host on the home network announces itself.
            if let Some((lan, key)) = lan.zip(key.as_ref()) {
                places.push(Successor {
                    device: [0; 32],
                    addresses: lan.find(&Slot::host(key)),
                    tunnel: None,
                });
            }
            let record = key.zip(lookup);
            let identity = self.identity.clone();
            let inbox = Inbox {
                session: session.number,
                sender,
            };
            session.tasks.spawn(async move {
                if let Some((key, lookup)) = record {
                    let slot = Slot::host(&key);
                    let found = lookup.get(&slot).await;
                    if let Some((writer, record)) =
                        found.and_then(|data| slot.open(&data, now().as_secs()).ok())
                    {
                        if hosts.contains(&writer) {
                            places.push(Successor {
                                device: writer,
                                addresses: record.addresses,
                                tunnel: record.tunnel,
                            });
                        }
                    }
                }
                let other =
                    match net::bind(0).and_then(|socket| net::endpoint(socket, &identity, false)) {
                        Ok(endpoint) => reach::probe(endpoint, places, hosts).await,
                        Err(_) => None,
                    };
                inbox.send(Message::Other(other.map(Box::new))).await;
            });
        }
        if let Some(device) = move_to {
            let mut handoff = self.store.handoff(&id);
            handoff.moved = now().as_secs();
            self.store.set_handoff(&id, &handoff)?;
            self.move_host(device).await?;
        }
        Ok(())
    }

    /// HST-19: whether to move the host now, and to whom.
    fn doing_badly(
        &mut self,
        state: &State,
        next: &[Successor],
    ) -> anyhow::Result<Option<DeviceId>> {
        let stats = self.store.stats();
        let session = self.session.as_mut().context("no group is open")?;
        let Role::Host(hosting) = &mut session.role else {
            return Ok(None);
        };
        let reports: Vec<&Report> = hosting
            .peers
            .values()
            .filter_map(|p| p.report.as_ref())
            .collect();
        let bad = reports
            .iter()
            .filter(|r| {
                r.delay_ms.is_some_and(|d| d > BAD_DELAY_MS)
                    || r.loss_permille.is_some_and(|l| l > BAD_LOSS_PERMILLE)
            })
            .count();
        if bad * 2 > reports.len() {
            hosting.bad_since.get_or_insert_with(Instant::now);
        } else {
            hosting.bad_since = None;
        }
        let time = now().as_secs();
        let dropping = stats.drops_since(time.saturating_sub(DROPS_SPAN)) >= DROPS;
        let slow = hosting.bad_since.is_some_and(|t| t.elapsed() >= BAD_FOR);
        let moved = self.store.handoff(&session.group.id).moved;
        if !(slow || dropping) || time < moved + BETWEEN_MOVES {
            hosting.waiting_since = None;
            return Ok(None);
        }
        let members = u32::try_from(state.members.len()).unwrap_or(u32::MAX);
        let good = next.first().filter(|first| {
            hosting.peers.values().any(|p| {
                p.device.device == first.device
                    && p.report.as_ref().is_some_and(|r| good_enough(r, members))
            })
        });
        let since = *hosting.waiting_since.get_or_insert_with(Instant::now);
        let now_is_fine = forward::quiet_for(5) || since.elapsed() >= WAIT_FOR_QUIET;
        Ok(good.filter(|_| now_is_fine).map(|s| s.device))
    }
}

/// HST-3: running on the battery counts against a PC.
fn on_battery() -> bool {
    #[cfg(windows)]
    return mumo_windows::on_battery();
    #[cfg(not(windows))]
    false
}

/// Give a last message time to leave.
pub(super) async fn let_it_leave() {
    sleep(Duration::from_millis(300)).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(upload: u32, hours: u32, drops: u32) -> Report {
        Report {
            can_host: true,
            open: true,
            upload_kbit: Some(upload),
            hours,
            drops,
            ..Report::default()
        }
    }

    fn order(mut candidates: Vec<(DeviceId, Report)>, members: u32) -> Vec<u8> {
        rank(&mut candidates, members);
        candidates.into_iter().map(|c| c.0[0]).collect()
    }

    #[test]
    fn hst4_the_most_dependable_of_those_good_enough_comes_first() {
        // Five members need 70 x 4 x 4 = 1120 kbit/s.
        let fast = (([1; 32]), report(50_000, 2, 3));
        let steady = (([2; 32]), report(2_000, 40, 0));
        let slow = (([3; 32]), report(500, 300, 0));
        let mut never = (([4; 32]), report(50_000, 300, 0));
        never.1.can_host = false;
        let all = vec![fast.clone(), steady.clone(), slow.clone(), never];
        assert_eq!(order(all.clone(), 5), [2, 1, 3]);
        // A group of two needs little: the long-serving slow PC will do.
        assert_eq!(order(all, 2), [3, 2, 1]);
        // Behind hole punching or on battery comes after.
        let mut shut = steady.clone();
        shut.1.open = false;
        let mut battery = steady;
        battery.0 = [5; 32];
        battery.1.on_battery = true;
        assert_eq!(order(vec![shut, battery, fast], 5), [1, 5, 2]);
    }

    #[test]
    fn hst4_what_is_not_known_rules_nobody_out() {
        let unknown = Report {
            can_host: true,
            ..Report::default()
        };
        assert!(good_enough(&unknown, 25));
        let far = Report {
            delay_ms: Some(150),
            ..unknown.clone()
        };
        let lossy = Report {
            loss_permille: Some(20),
            ..unknown
        };
        assert!(!good_enough(&far, 2) && !good_enough(&lossy, 2));
    }

    #[test]
    fn hst8_the_host_with_more_members_wins_then_the_newer_term() {
        let standing = |term, connected| Standing { term, connected };
        let (a, b) = ([1; 32], [2; 32]);
        assert!(standing(1, 2).beats(&b, standing(9, 1), &a));
        assert!(standing(3, 1).beats(&b, standing(2, 1), &a));
        // All equal: the lower device ID, and never both.
        assert!(standing(1, 1).beats(&a, standing(1, 1), &b));
        assert!(!standing(1, 1).beats(&b, standing(1, 1), &a));
    }

    #[test]
    fn hst7_each_in_line_waits_longer() {
        let next: Vec<Successor> = [1, 2]
            .iter()
            .map(|n| Successor {
                device: [*n; 32],
                addresses: Vec::new(),
                tunnel: None,
            })
            .collect();
        assert_eq!(place(&next, &[1; 32]), 0);
        assert_eq!(place(&next, &[2; 32]), 1);
        assert_eq!(place(&next, &[3; 32]), 2);
        assert_eq!(place(&[], &[3; 32]), 1);
    }
}
