# Decisions

## From the developer interview (2026-12-23)

| # | Decision |
|---|---|
| D1 | Fork Mumble's client and server and add a separate background process. Unmodified Mumble apps can join temporary public servers only, not private groups. |
| D2 | Design for groups of up to 25, all able to talk at once. |
| D3 | Connect directly first, then relay through a reachable friend; tunnels are optional extras. |
| D4 | The host cannot read chats or direct messages. Voice uses network encryption; the host's PC can technically access it. |
| D5 | New members see older group chat (an admin can turn this off). Removed members keep what they already have. |
| D6 | No passwords. Device keys, invite links with admin approval, a one-time code for a second device. Losing every device means a new invite. |
| D7 | BSD-3-Clause. Make the repository public once there is working code. |
| D8 | Ship unsigned installers for now. |
| D9 | Version 1 covers the whole brief. Mumble's existing voice encryption is enough; if relaying through friends made it difficult, prefer a Cloudflare tunnel. |
| D10 | Use the BitTorrent lookup network and public address-check servers to find friends, as the last automatic step. Accepted after the alternatives were compared (spec 02). |
| D11 | Keep history until an admin sets a limit; images and files up to 10 MB; only the creator and chosen admins approve new people. |
| D12 | Friends' devices may hold direct messages until the recipient is online, if easy to implement. |
| D13 | The upload needed by large groups is acceptable. A paid dedicated host may be added later, for large groups, poor connections or hosting chats. Not in version 1. |
| D14 | Pinggy will not be implemented, in version 1 or later. Cloudflare is the only tunnel (2026-12-26). |

### Outcome of the condition in D12

It is easy enough, so it is included, in M2. It reuses the sync and encryption
that group chat already needs. The added work is a sealed envelope type, rules
for holding, expiring and deleting envelopes, a delivery receipt, and tests. No
new connection type or cryptography is needed (spec 03, CHT-6 and CHT-13).

### Outcome of the condition in D9

Relaying through a friend does **not** make encryption harder. The relay
forwards sealed packets and holds no key for either the outer connection
between the two background processes or Mumble's own encryption inside it
(spec 02, CON-6). The order in D3 therefore stands. Cloudflare is included in
version 1 as an optional tunnel. End-to-end encrypted voice stays out of
version 1.

## Design choices made while writing the specs

These were not put to the developer. Each can be changed before the milestone
that builds it.

| # | Choice | Reason |
|---|---|---|
| A1 | The background process ("agent") is written in Rust. | It parses untrusted network data, so memory safety matters; it also builds for macOS, iOS and Android. |
| A2 | Chat lives in the agent, not the Mumble server. | Every member keeps a copy, hosting or not, and the server never sees message text. |
| A3 | Agents talk over QUIC; the Mumble server listens only on localhost. | One port to open, members-only access, forward secrecy, opaque relaying. |
| A4 | Mumble code is imported with `git subtree`. | One repository, and upstream fixes can still be merged. |
| A5 | One server process per hosted server. | Isolation without Mumble's GPL-licensed Ice control interface. |
| A6 | Friends who hold a direct message see who it is for, its size and when it arrived, not who sent it or what it says. Copies expire after 30 days. | Limits what a holder learns and how much it stores. |
| A7 | The background mode is a per-user tray process, not a Windows service. | Runs without administrator rights. It only runs while the user is signed in. |
| A8 | Voice starts at 40 kbit/s (Mumble's client default). | Mumble's server default (558 kbit/s) is an upper limit, not a sensible starting quality. |
| A9 | The base is Mumble's 1.6.x branch (commit in `docs/upstream-changes.md`), not the 1.5.x stable releases. | 1.6 reworks the server database, which the fork would otherwise have to move to later. It was at release candidate 2 when imported. |
| A10 | Agent TLS uses the aws-lc-rs library with post-quantum key exchange preferred. | It is rustls's supported default; the older `ring` provider is deprecated there. |
