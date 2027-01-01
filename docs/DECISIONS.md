# Decisions

## From the developer interview (2026-12-23)

| # | Decision |
|---|---|
| D1 | Fork Mumble's client and server and add a separate background process. Unmodified Mumble apps can join temporary public servers only, not private groups. |
| D2 | Design for groups of up to 25, all able to talk at once. |
| D3 | Connect directly; the Cloudflare tunnel is an optional extra. Friends do not relay for each other (D15). |
| D4 | The host cannot read chats or direct messages. Voice uses network encryption; the host's PC can technically access it. |
| D5 | New members see older group chat (an admin can turn this off). Removed members keep what they already have. |
| D6 | No passwords. Device keys, invite links with admin approval, a one-time code for a second device. Losing every device means a new invite. |
| D7 | BSD-3-Clause. Make the repository public once there is working code. |
| D8 | Ship unsigned installers for now. |
| D9 | Version 1 covers the whole brief. Mumble's existing voice encryption is enough. |
| D10 | Use the BitTorrent lookup network and public address-check servers to find friends, as the last automatic step. Accepted after the alternatives were compared (spec 02). |
| D11 | Keep history until an admin sets a limit; images and files up to 10 MB; only the creator and chosen admins approve new people. |
| D12 | Friends' devices may hold direct messages until the recipient is online, if easy to implement. |
| D13 | The upload needed by large groups is acceptable. A paid dedicated host may be added later, for large groups, poor connections or hosting chats. Not in version 1. |
| D14 | Pinggy will not be implemented, in version 1 or later. Cloudflare is the only tunnel (2026-12-26). |
| D15 | No relaying through friends. Everyone must be able to reach the host, so the host is chosen for that (spec 04, HST-4). Replaces the relay step in D3 (2026-12-26). |
| D16 | A group's voice setup follows whichever PC is hosting. Members host while the creator is offline, and one PC can host several groups (2026-12-27). |
| D17 | A friend's PC can host a group its owner is not in, and the owner can turn this off (spec 09, 2026-12-27). |
| D18 | Look into friends of friends hosting. Outcome: possible, included as an opt-in, two-way option (spec 09, LND-9 to LND-11). |
| D19 | A PC outside the group may host although its owner could listen to voice. The group is warned; voice is not end to end encrypted in version 1 (LND-13, 2026-12-27). |
| D20 | M1 must connect friends without a manual port forward, also when UPnP and NAT-PMP fail, and find a host again when its IP or tunnel address changes. Hole punching, the lookup network and the one-click Cloudflare tunnel move from M3 and M4 into M1, ahead of M2 (2026-12-27). |
| D21 | Make desktop Linux test builds now, as AppImage, `.deb`, `.rpm` and pacman packages, built on the oldest distribution practical (2026-12-29). |
| D22 | In M2 chat syncs through the hosting PC. While it is off, messages wait on the sender's PC. Friends' PCs take over hosting in M3 (2026-12-29). |
| D23 | Chat history is kept one year by default and the limit can be changed. Messages for someone offline are kept until delivered, however long that takes. Replaces the history part of D11 and the 30 days of A6 (2026-12-29). |
| D24 | Post-quantum protection for the keys that keep chat secret now; post-quantum signatures later (2026-12-29). |
| D25 | Test groups made with earlier builds are recreated, not converted (2026-12-29). |
| D26 | Private group chats among chosen members, beside channels and direct messages. Text channels are separate from voice rooms (2026-12-29). |
| D27 | The creator controls who makes channels; a channel's maker and the creator rename or delete it. People edit and delete their own messages; admins delete in channels (2026-12-29). |
| D28 | Animated custom stickers, added by anyone unless the creator turns them off; people can stop or disable animation. Same avatar in every group unless chosen otherwise. Pictures only in M2, other files later. Desktop notifications, unread counts, replies, reactions, mentions (2026-12-29). |
| D29 | The pop-out is one window with all chats, the list of them on the right. A host holds up to 900 MB of waiting messages, adjustable under advanced settings. Links show their address before opening, with no previews (2026-12-29). |
| D30 | M3: each PC's upload, delay, jitter and bufferbloat are first measured against Cloudflare's speed test servers after first run, then checked between friends. It is not a service Cloudflare offers to apps and may be limited or stop; the friend checks and ordinary use carry on without it (2027-01-01). |
| D31 | A working host is kept when the creator or a better PC comes online. It moves only when it goes away, performs badly for a while, or an admin moves it. The host has to be good enough and dependable, not the best. No upload tests with 2 online (2027-01-01). |
| D32 | Every online member keeps a sealed copy of messages waiting for someone offline, so that they are delivered whoever hosts. More members see that a message is waiting, for whom and how big, but not from whom or what (2027-01-01). |
| D33 | Voice rooms, permissions and bans follow the host as a copy the host shares. Admin-signed room changes are not built. It replaces A14 (2027-01-01). |
| D34 | Automatic bitrate (VOI-1) moves to a later milestone. Tray mode and local network discovery stay in M3 (2027-01-01). |

### Outcome of the condition in D12

It is easy enough, so it is included, in M2. It reuses the sync and encryption
that group chat already needs. The added work is a sealed envelope type, rules
for holding and deleting envelopes, a delivery receipt, and tests (spec 03,
CHT-6 and CHT-13).

### Effect of D15

A member cannot join voice only when the host does not accept incoming
connections from outside, hole punching fails for that member, and no tunnel is
on. A relay would have helped in one more case: a friend who accepts
connections but has too little upload to host. That case is now covered by
making such a friend the host anyway, or by the tunnel.

End-to-end encrypted voice stays out of version 1.

## Design choices made while writing the specs

These were not put to the developer. Each can be changed before the milestone
that builds it.

| # | Choice | Reason |
|---|---|---|
| A1 | The background process ("agent") is written in Rust. | It parses untrusted network data, so memory safety matters; it also builds for macOS, iOS and Android. |
| A2 | Chat lives in the agent, not the Mumble server. | Every member keeps a copy, hosting or not, and the server never sees message text. |
| A3 | Agents talk over QUIC; the Mumble server listens only on localhost. | One port to open, members-only access, forward secrecy. |
| A4 | Mumble code is imported with `git subtree`. | One repository, and upstream fixes can still be merged. |
| A5 | One server process per hosted server. | Isolation without Mumble's GPL-licensed Ice control interface. |
| A6 | Whoever holds a direct message sees who it is for, its size and when it arrived, not who sent it or what it says, from the envelope. A hosting PC can still tell which member's connection handed it over. | Limits what a holder learns. |
| A7 | The background mode is a per-user tray process, not a Windows service. | Runs without administrator rights. It only runs while the user is signed in. |
| A8 | Voice starts at 40 kbit/s (Mumble's client default). | Mumble's server default (558 kbit/s) is an upper limit, not a sensible starting quality. |
| A9 | The base is Mumble's 1.6.x branch (commit in `docs/upstream-changes.md`), not the 1.5.x stable releases. | 1.6 reworks the server database, which the fork would otherwise have to move to later. It was at release candidate 2 when imported. |
| A10 | Agent TLS uses the aws-lc-rs library with post-quantum key exchange preferred. | It is rustls's supported default; the older `ring` provider is deprecated there. |
| A11 | The client and agent talk over the agent's standard input and output. The background mode keeps the client running, so this stays (ARC-5). | Only the client that started the agent can reach it, with no pipe permissions or tokens to get wrong. |
| A12 | In M1 only the hosting PC creates invites, and one group is in view at a time. Groups this PC hosts keep running while the app does (A25). | Invites by others come with host records (M3). |
| A13 | If two admins remove each other while apart, the longer-standing one wins. | Otherwise a removed admin could remove others by building on an old copy of the group. |
| A14 | (Replaced by D33.) The voice setup is stored as admin-signed changes in the group log, not as copies of the host's database. | A host that is not a member or not an admin cannot alter it, and changes made while apart merge instead of being dropped. It needs the client to send room and permission changes to its agent. |
| A15 | Lending to friends is on by default; friends of friends is off. | The request asks for a setting that can be turned off; strangers are a bigger step. |
| A16 | A friend is anyone who shares a group with you; there is no friend list. | Nothing extra to set up. |
| A17 | A PC is set up to stand by in advance, by any member who is its owner's friend. | It must work when the creator is offline. |
| A18 | The outside address comes from api.ipify.org, with STUN as the fallback (CON-4). | Asked for after the first Windows test. It works over ordinary HTTPS, and the service says it keeps no visitor information. |
| A19 | The host tells a removed member it was removed when that member next connects. | A member who was away would otherwise retry forever. They learn only their own removal. |
| A20 | In M1 the first-run questions are a name, then a new group or an invite. Sound setup is Mumble's own wizard, and the connection check is in the group panel. | Avatars come with M2 and the background mode with M3, so their wizard steps would have nothing behind them yet. |
| A21 | The tunnel carries the agents' own QUIC packets, one per WebSocket message (ARC-8). | One connection type, one authentication and one set of tests, whichever way friends arrive. Cloudflare sees only encrypted packets. It replaces "TLS inside a WebSocket". |
| A22 | A named tunnel with the person's own token (CON-9, SEC-17) is not in M1. | It needs a Cloudflare account and a domain. The quick tunnel needs neither, and its changing address is found through the lookup network. |
| A23 | Hole punching is coordinated through the lookup network alone, not through a member both can reach (CON-2). | Members do not connect to each other yet, and this works with nobody else online. |
| A24 | A member who was away while someone was removed, and whose host has also moved since, needs a new invite. | The place of the host's address record follows the group key (CON-13), which that member does not have yet. |
| A25 | A PC that hosts several groups gives each its own port, the first one keeping the PC's port (HST-12, CON-3). | Sharing one port needs the agent to tell groups apart during the handshake. It can come with the hosting work in M3. |
| A26 | Mumopolis shares nothing on a PC with an installed Mumble (INS-9). Keys, groups and options from earlier versions move over; sound settings and Mumble's client certificate do not, so the sound wizard runs once more. | Both used Mumble's names, so they read and overwrote each other's settings, database and plugins. The old settings file is Mumble's as much as ours. |
| A27 | On Linux, keys are protected by file permissions only. | It works on every desktop, with or without a keyring. Another program running as the same user could read them. A keyring can come later. |
| A28 | The Linux packages are made with linuxdeploy and nFPM from one build in an Ubuntu 22.04 container. Electron's builder is not used. | Mumopolis is a Qt program, not an Electron one. The container does not disappear when GitHub retires its 22.04 runners. 22.04 is the oldest Ubuntu with the Qt 6.2 that Mumble needs. |
| A29 | The `.deb`, `.rpm` and pacman packages carry the same libraries as the AppImage. | Library versions differ between distributions, so packages that used each system's own would need one build per distribution. The cost is size, and that fixes to these libraries arrive only with a new Mumopolis build. That includes OpenSSL, so that no system's version matters; plain `libssl.so` links beside it keep Qt from loading a second one. |
| A30 | The agent writes a small file naming the members, their roles and which connection is whose, and Mumble's server reads it (VOI-8). | The agent already knows who is calling from their device key. Trusting a certificate hash that a member reports would let one claim another's, and Mumble's own remote control (Ice) is GPL-licensed (A5). |
| A31 | A group admin is a voice server admin. There is no separate voice role. | One place to manage it, "Make admin" in the member list, and it follows the group log to a new host later (HST-11). |
| A32 | A full host keeps what it holds and takes no more, and the sender's copy waits (CHT-14). | Nothing that someone was told would arrive is thrown away. |
| A33 | Direct messages and private group chats are sealed to each person separately, without a shared chat key. | At 25 members the extra size is small, and there is no key to hand over or rotate. |
| A34 | The group history limit, who may make channels and whether custom stickers are allowed are set in the group log. The limit is set by admins, the other two by the creator. | They must be the same for everyone and hard to forge. |
| A35 | The agent decodes and re-encodes every picture, both when sending and when receiving. The client only shows pictures the agent made. | Removes hidden data such as where a photo was taken, and keeps hostile files away from the client's picture readers. |
| A36 | Private keys for ML-KEM are kept beside the other keys; identities from earlier builds gain one and keep their person and device keys. | No one has to make a new identity, only new test groups. |
| A37 | The voice server limits comments and channel descriptions like pictures, not like text messages, whose limit stays at 1 character. | Message text must not reach the voice server (SEC-7), but a comment is part of a profile. |
| A38 | In the background mode the whole client hides in the tray, rather than leaving the agent running alone. | The agent stays the client's own child, reachable by no other program, and Mumble already has the tray icon. The cost is the client's memory use. |
| A39 | Local network discovery uses the mdns-sd library. | Writing mDNS ourselves would be more code on an open network port. |
| A40 | Hosting several groups on one PC has no upload budget or priority yet (HST-15, HST-16). | Nothing measures how much a group uses, and with groups of friends it has not been needed. |
