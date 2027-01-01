# Mumopolis plan

## Goal

A Windows app that a non-technical person can install and use to talk and chat
with friends, where one friend's PC is the server and another takes over if it
goes away. Windows comes first. Linux, macOS, iOS and Android are also
supported operating systems, to follow later. Linux test builds are made
already (D21).

## Shape

Three programs on each PC (spec 01):

1. **Client**: Mumble's desktop app, restyled, with groups and chat.
2. **Agent**: new background process for identity, finding friends,
   connections, failover and chat history.
3. **Server**: Mumble's server, started by the agent only when this PC hosts.

## Milestones

Each milestone ends with its exit tests passing and its security gate met. Do
not start the next one with an open high-severity finding.

### M0: Foundations and experiments

- Import Mumble; build client and server on Windows and Linux (`ice=OFF`).
- Repository layout, linting, Linux CI, Windows build workflow (spec 07).
- Remove Mumble's calls to mumble.info (spec 08, SEC-20).
- Experiments, each with a written result in `docs/experiments/`:
  1. Voice through agent-to-agent QUIC: added delay and jitter.
  2. Cloudflare quick tunnel carrying a WebSocket stream with voice.
  3. Lookup-network publish and find time from two home connections.
  4. Hole punching between typical home routers.
- **Security gate:** dependency, secret and static scans run in CI; a packet
  capture of an idle client shows no unlisted destination.
- **Exit:** added delay under 10 ms on a LAN; a go or no-go for the tunnel.

### M1: Voice, temporary chat and invites (first usable build)

- Device identity, group creation, invite link and admin approval (spec 03).
- Direct connections: local network, IPv6, UPnP/NAT-PMP/PCP (spec 02).
- Without a port forward: the lookup network, UDP hole punching and the
  one-click Cloudflare tunnel. A host that moves is found again (spec 02, D20).
- One fixed host (the creator); temporary text chat, end to end encrypted.
- Installer and first-run wizard (spec 06).
- Once it works: make the repository public (D7) and turn on private
  vulnerability reporting. Publish it as a clearly marked test release.
- **Security gate:** SEC-1 to SEC-6 tested; invite and handshake parsers
  fuzzed; non-members provably cannot reach the server; forged or replayed
  host records rejected (SEC-12, SEC-13).
- **Exit:** two non-technical testers on different home networks talk within 10
  minutes of downloading, without help.

### M2: Permanent chat

Built in this order, each step tested on Linux before the next:

1. The avatar limit on the voice server.
2. Post-quantum sealing (CRY-2), before any history is stored.
3. Encrypted message database (CHT-11).
4. Sync through the host with no duplicates (CHT-3, CHT-15).
5. Channels, "general" and who may make them (CHT-16).
6. Direct messages, private group chats, holding and receipts (CHT-13, CHT-14).
7. Chat in the main window and the pop-out (spec 05).
8. Pictures, links, emoji, stickers, replies, reactions, mentions,
   notifications (CHT-18, CHT-19).
9. Avatars in chat and voice (CHT-12).
10. History limit, editing and deleting (CHT-10, CHT-17).
11. Security gate, then a Windows build for the developer to test. No Linux
    packages and no merge to main until that test is done.

- **Security gate:** SEC-7 to SEC-11, SEC-21 and SEC-26; the host's disk and
  memory dumps of the server process contain no message text; removed members
  get no new keys.
- **Exit:** a member offline for a day catches up completely, including direct
  messages whose sender has since gone offline. A day is only the test: there is
  no time limit on delivery.

### M3: Staying up

- Upload measurement, reachability and reliability scores, host choice,
  failover (spec 04).
- Voice rooms, permissions and bans follow the host (HST-11).
- Members host while the creator is offline; one PC hosts several groups
  (HST-12 to HST-14; the upload budget of HST-15 and HST-16 later).
- Address records passed on by members, and local network discovery (spec 02).
- Background mode in the tray.
- **Security gate:** forged or replayed host claims rejected after a failover
  (SEC-12, SEC-13); groups on one PC kept apart (SEC-25).
- **Exit:** with 5 nodes, killing the host restores voice within 30 seconds with
  rooms and permissions intact; a group whose addresses all changed reconnects
  without a new link; one PC hosts three groups whose members cannot see each
  other.

### M4: Reach and extras

- Named Cloudflare tunnels with the person's own token (spec 02).
- Automatic voice bitrate (VOI-1).
- Temporary public servers for guests; several servers per group (spec 04).
- Lending PCs to friends, then to friends of friends (spec 09).
- Second device with a one-time code (spec 03).
- Remaining Mumble features checked against spec 05.
- **Security gate:** SEC-15 to SEC-19 and SEC-22 to SEC-24; a public guest
  server cannot reach any private group data; downloaded tools are verified.
- **Exit:** every row of the traceability table below has a passing test.

### M5: Release version 1

- Load test: 25 members, all talking.
- Independent security review and fixes.
- Publish the first full release with checksums and update signatures.
- Apply to SignPath Foundation for free signing (needs a public release).
- **Security gate:** all of spec 08's release checklist.

## Later, not in version 1

**Paid dedicated host** (D13): an optional always-on machine for large groups,
poor connections or keeping chats available. Version 1 only has to leave room
for it (ARC-11). Payment, operations and privacy terms need their own design.
It would be optional, so groups without it still need no hosted server.

## Security, throughout

| When | Step |
|---|---|
| Every push | Lint, tests, secret scan, dependency audit, license check |
| Every pull request | Review against the threat model if it touches network input, keys or storage |
| Nightly (from M1) | Fuzzing of every parser of network data |
| Monthly | Merge upstream Mumble fixes; check its advisories |
| Each milestone | Its gate above; update the threat model |
| Before release | Outside review, penetration test of a live group |

## Risks

| Risk | Effect | Answer |
|---|---|---|
| Nobody in a group accepts incoming connections (mobile or carrier-grade NAT) | No voice without a tunnel or a lent PC | Say so in the wizard; offer a Cloudflare tunnel; lent PCs (spec 09) |
| A lent PC belongs to someone the members do not know | Could listen to voice; sees IP addresses; could disrupt | Two-way permission, a warning that they could listen, friends of friends off by default (spec 09) |
| One PC hosting several groups runs out of upload | Choppy voice for all of them | Owner's limits; hosts advertise what is left (HST-15) |
| All 25 talk at once | Host needs about 40 Mbit/s upload (spec 04) | Accepted (D13). Choose the host by upload; lower bitrate automatically; warn |
| Unsigned installer | Windows warns "protected your PC"; some will stop | Explain in the download instructions; sign after release |
| Free tunnels are temporary | Addresses change | Reconnect and republish automatically; tunnels stay a fallback |
| Forked client drifts from Mumble | Security fixes get harder to merge | Small marked changes; new code outside Mumble's files |
| Phones later | Mumble's desktop app does not give a mobile app | Reuse the agent; write new mobile screens; phones do not host |
| CI minutes run out while the repository is still private (until M1, D7) | Builds stop | Cache, cancel old runs, build Windows only on request and main. The private-repository limit no longer applies once public |

## Traceability to the brief

| Brief item | Spec | Milestone |
|---|---|---|
| Local Mumble server, several servers | 04 | M1, M4 |
| Upload test, disconnect tracking, reachability | 04 | M3 |
| Best node hosts, failover, cluster recovery | 04, 02 | M3 |
| Voice setup follows the host; several groups on one PC | 04 | M3 |
| Friends and friends of friends lend their PCs | 09 | M4 |
| Private to the group, validated users, re-invite | 03 | M1 |
| UPnP, Cloudflare, or local only | 02 | M1 |
| Tracking changed addresses and tunnel URLs | 02 | M1 |
| Background mode, finding nodes | 02, 05 | M3 |
| Quick invite link | 03 | M1 |
| Permanent group chat mirrored on all nodes, DMs | 03 | M2 |
| Temporary chat, encryption in transit and at rest | 03, 08 | M1, M2 |
| Per-user volume, echo cancellation, all Mumble audio features | 05 | M1, M4 |
| Automatic and manual bitrate | 05 | M4 |
| Avatars; settings follow the user | 03 | M2, M4 |
| Temporary public server with link | 04 | M4 |
| Windows first, portable later | 01 | all |
| Installer and wizard | 06 | M1 |
| Tests, linting, GitHub Actions rules | 07 | M0 onward |
| Mumble licenses | THIRD_PARTY_NOTICES.md, 06 | M0 onward |
