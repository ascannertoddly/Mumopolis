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

## Choosing

- **HST-4** A candidate must be reachable or have a tunnel. Score in order:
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
  HST-8 applies and chat histories merge (CHT-3). Server settings changed on
  the losing side are dropped.
- **HST-10** Target: voice back within 30 seconds.

## Server state

- **HST-11** The host takes a consistent copy of the server database after
  changes (channels, permissions, registrations, bans), signs and encrypts it
  and shares it with members. A new host starts from the newest valid copy
  from the highest term. Check its format before loading it.
- **HST-12** A group may run several servers, each its own process with its own
  database and local port. A PC in several groups may host for more than one.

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
