# 04. Hosting, host choice and failover

## Measuring

- **HST-1** Upload speed is measured between members with a short, capped test,
  at first meeting and then at most daily, never while someone is speaking.
  The user can enter a figure or turn testing off.
- **HST-2** Each agent records uptime, disconnects over the last 7 days, outside
  reachability, which members it can connect to, round-trip times, power source
  and metered connection.
- **HST-3** A member can choose "never host". Metered connections and battery
  power lower the score sharply.

## Who can host

- **HST-13** Any eligible member can host, whether or not the creator or an
  admin is online. Nothing needed to start, join or talk depends on them.
  Admitting new people still does (INV-3).
- **HST-14** A friend's PC that is not in the group can stand by to host it
  (spec 09). It is chosen only when no member can host.

## Choosing

- **HST-4** A candidate must be reachable or have a tunnel. Members come
  before PCs lent by non-members (spec 09). Within each, score in order:
  how many online members can connect to it (most first, since nobody relays),
  enough upload for the group, accepting connections without hole punching,
  reliability, low typical delay, upload surplus. Ties go to the lowest device
  ID, so everyone computes the same answer.
- **HST-5** A healthy host is not replaced just because a better one appears,
  except when another candidate can be reached by more of the online members.
  An admin can move the host by hand.

Rough upload need at 40 kbit/s voice: about 70 kbit/s per stream with
overhead, times talkers, times listeners. In a group of 25 that is about 5
Mbit/s with 3 talking and about 42 Mbit/s with all 25 talking. Measure this in
M0 and replace the estimate.

## Failover

- **HST-6** The host holds a numbered term, announced in a signed host record
  and refreshed every 2 seconds.
- **HST-7** After 10 seconds of silence, if most online members cannot reach
  the host, they elect the next-ranked candidate, which starts its server with
  term + 1. One member who alone cannot reach the host does not start an
  election; their app says why (VOI-3).
- **HST-8** On seeing a higher term (or the same term from a better-ranked
  device) a host steps down and hands its clients over.
- **HST-9** If the network splits, each side may have a host. On rejoining,
  HST-8 applies, and chat histories (CHT-3) and group settings (HST-11) merge.
- **HST-10** Target: voice back within 30 seconds.

## Settings follow the host

- **HST-11** The group's voice setup belongs to the group, not to a PC: its
  voice servers, rooms, permissions, admin roles, bans and bandwidth limits.
  Each change is an operation signed by the admin who made it, kept in the
  group log (GRP-1) and merged like the rest of it (GRP-3). A new host builds
  its server from the log before accepting anyone. A change made on a host that
  no admin signed is not carried over. Registrations come from the membership
  list (ID-3). Until this is built, admin roles come from the log (VOI-9), while
  channels, permissions and bans stay in the database of the PC that hosts.

## Several servers on one PC

- **HST-12** A group may run several voice servers. A PC may host for several
  groups at once, including groups its owner is not in (spec 09). Each server
  is its own process with its own database and local port. All share the PC's
  one outside port (CON-3; until that is built, each group has its own, A25),
  and the agent keeps their members and keys apart. A hosted group keeps
  running while its host disconnects from voice or looks at another group.
- **HST-15** The owner can set the most upload and the most servers this PC
  gives to hosting. A candidate advertises what it has left, and HST-4 uses that
  figure, not its total. Two groups that pick the same PC at once are settled by
  that PC: it accepts what fits, and the other group takes its next candidate.
- **HST-16** When there is not enough for everything, the owner's own groups
  come first, then friends' groups, then friends of friends. A server is not
  moved in mid-conversation only to make room, unless an own group needs it.

Example: the creators of two groups are offline. One friend who can host them
is online, so that PC runs both, plus its owner's own group: three servers for
three separate sets of people, none able to see or hear another.

## Public guest servers

- **PUB-1** "Invite guests" starts a separate server process with its own
  database and certificate, listening on its own public port (router mapping or
  tunnel), with a random password inside a `mumble://` link. Unmodified Mumble
  apps can join.
- **PUB-2** It has no access to group keys, history or members. Guest chat is
  Mumble's own, which the host can read; the app says so.
- **PUB-3** Limits: 10 guests by default, rate limits, automatic shutdown when
  the inviter's app closes or after 12 idle hours. No failover.
- **PUB-4** The inviter is warned that guests can learn their IP address unless
  a tunnel is used.
- **PUB-5** Through a TCP-only tunnel, guests get voice over TCP.
