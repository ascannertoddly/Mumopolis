# 04. Hosting, host choice and failover

## Measuring

Nothing measured here may slow the person down: tests run in the background,
start only after 30 seconds without anyone talking, stop if someone talks, and
are skipped in "home network only" mode. The person can turn testing off or
enter an upload figure.

- **HST-1** Once after first run, the agent takes a baseline from Cloudflare's
  speed test servers (`speed.cloudflare.com`): delay and jitter when idle, upload
  speed, and delay while uploading (bufferbloat). It uploads for at most
  10 seconds and 25 MB. It sends Cloudflare only test bytes, and does not post
  results back. It is repeated after 30 days, or when the PC's outside address
  has changed and the figure is over a day old. A test that fails is not tried
  again for 6 hours.
- **HST-17** Between friends, a member times an upload of 1 MB to the host, only
  while 3 or more members are online, at most daily per PC. With 2 online there
  is nothing to choose on upload: either sends one voice stream.
- **HST-2** Each agent also learns from ordinary use, at no extra traffic: delay
  and loss to the host; time connected and unexpected drops over the last 14
  days (quitting the app is not a drop); whether connections from outside reach
  it; and whether it runs on battery. Members report these to the host.
- **HST-3** A member can choose "never host", or "Pause hosting" in the tray. A
  PC that is hosting then hands over as soon as someone else can. Battery power
  lowers the rank sharply. Noticing a metered connection comes later.

## Who can host

- **HST-13** Any eligible member can host, whether or not the creator or an
  admin is online. Nothing needed to start, join or talk depends on them.
  Admitting new people still does (INV-3).
- **HST-14** A friend's PC that is not in the group can stand by to host it
  (spec 09). It is chosen only when no member can host.

## Choosing

The host does not have to be the best, only good enough, and dependable.

- **HST-4** A candidate is eligible if it has the voice server, has not chosen
  "never host", and others can reach it: a port that is open from outside or a
  tunnel, before one that relies on hole punching. Members come before PCs lent
  by non-members (spec 09). It is **good enough** if its upload covers the group
  (about 70 kbit/s for each talker and listener, with 4 talking at once), and,
  where known, its typical delay is under 150 ms and its loss under 2 %. A figure
  not yet known does not rule anyone out. Among those good enough the most
  **reliable** comes first:
  `hours / (hours + 4 x drops + 4)`, from HST-2's last 14 days. Ties go to the
  lowest device ID. If none is good enough, the same order applies to all who
  are eligible.
- **HST-5** A working host is not replaced because a better one appears, and
  the creator coming online does not take hosting back. An admin can move the
  host by hand.
- **HST-18** The host ranks the others as **next in line** and sends that list,
  with their addresses, to every connected member, again whenever it changes.
- **HST-19** The host is replaced while online only if, for 2 minutes, most
  members see delay over 250 ms or loss over 5 %, or it has dropped 3 times in
  30 minutes, and another candidate is good enough. The move waits up to a
  minute for nobody to be talking, and happens at most once in 10 minutes.

Rough upload need at 40 kbit/s voice: about 70 kbit/s per stream with
overhead, times talkers, times listeners. In a group of 25 that is about 5
Mbit/s with 3 talking and about 42 Mbit/s with all 25 talking.

## Finding the host

- **HST-6** The host holds a numbered term and keeps a signed, encrypted note on
  the lookup network (CON-11 to CON-13) with its term, addresses and how many
  members are connected.
- **HST-20** A PC that starts looks for a host before becoming one: it tries the
  addresses it remembers, what is announced on its home network (CON-12) and
  that note. If a host answers, it joins it. If it is eligible and none answers,
  it hosts: at once if it is the group's only PC, after 10 seconds if it was the
  last host, and otherwise after 20 seconds, plus 15 for each PC ahead of it in
  the last "next in line" list it saw.

## Failover

- **HST-7** A host that quits says so and names who is next, who starts at once.
  A host that just disappears is noticed within about 10 seconds. The first in
  line keeps looking for a host for 5 more seconds, then starts with term + 1.
  The others try it, and the second in line starts if the first has not appeared
  within 15 seconds, and so on down the list. There is no vote: members are
  connected only to the host.
- **HST-8** If two PCs host at once, the one with more members connected wins,
  then the higher term, then the lower device ID. The other stops its server and
  tells its members where to go.
- **HST-9** If the network splits, each side may have a host. On rejoining,
  HST-8 applies, and chat histories (CHT-20) and group settings (HST-11) merge.
- **HST-10** Target: voice back within 30 seconds.

## Settings follow the host

- **HST-11** The group's voice setup follows the group, not the PC: voice rooms
  and their links, permissions and permission groups, and bans. The host writes
  a copy when they change and sends it to every member, and a new host loads
  that copy before anyone connects. Admin roles and registrations come from the
  signed membership list (VOI-9, ID-3), so the copy cannot add a member or an
  admin. It is taken on the host's word: a dishonest host could alter rooms and
  permissions. Up to 1 MB.

## Several servers on one PC

- **HST-12** A group may run several voice servers. A PC may host for several
  groups at once, including groups its owner is not in (spec 09). Each server
  is its own process with its own database and local port. All share the PC's
  one outside port (CON-3; until that is built, each group has its own, A25),
  and the agent keeps their members and keys apart. A hosted group keeps
  running while its host disconnects from voice or looks at another group.
- **HST-15** (later) The owner can set the most upload and the most servers this PC
  gives to hosting. A candidate advertises what it has left, and HST-4 uses that
  figure, not its total. Two groups that pick the same PC at once are settled by
  that PC: it accepts what fits, and the other group takes its next candidate.
- **HST-16** (later) When there is not enough for everything, the owner's own groups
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
