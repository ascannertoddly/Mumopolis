# 08. Security

## Protect

Voice, messages, files, private keys, group membership, members' IP addresses,
and members' PCs.

## Trust

- Members are invited friends, but a member may be careless, compromised or
  later removed.
- The host sees who is connected and can technically hear voice (D4). It cannot
  read text.
- Relays, tunnel companies, STUN servers, DHT nodes, internet providers and the
  local network are not trusted with content.
- Guests on public servers are hostile until shown otherwise.

## Not protected

A member recording what they can hear or see; malware on a member's PC; hiding
IP addresses from other members; a removed member's old copies.

## Requirements

| ID | Requirement |
|---|---|
| SEC-1 | Only keys in the membership log reach a group server or its data. The server listens on localhost only. |
| SEC-2 | All network traffic between agents is encrypted and authenticated in both directions. |
| SEC-3 | Invites are single use, expire and need admin approval. |
| SEC-4 | Unauthenticated peers get tight limits on size, rate and connection count. |
| SEC-5 | Private keys and database keys are protected by DPAPI and never logged or sent in clear. |
| SEC-6 | The client-agent pipe accepts only the current user. |
| SEC-7 | The server never receives message text in private groups. |
| SEC-8 | Stored history, files and server copies are encrypted. |
| SEC-9 | Removal rotates the group key and rendezvous secret before new messages are sent. |
| SEC-10 | Received files and names are treated as hostile: no path use, size and type limits, images re-encoded, marked as downloaded from the internet. |
| SEC-11 | No HTML rendering or remote loading in chat. |
| SEC-12 | Address and host records are signed, versioned and expire; older sequence numbers are ignored. |
| SEC-13 | Only an eligible member can claim to host; a false claim cannot grant membership or read text. |
| SEC-14 | Relays serve members only, with limits. |
| SEC-15 | Public guest servers are separate processes with no access to group secrets. |
| SEC-16 | Downloaded tools are verified before running; nothing is downloaded without consent. |
| SEC-17 | Tunnel tokens are stored encrypted. |
| SEC-18 | One-time device codes resist guessing (PAKE, expiry, attempt limit). |
| SEC-19 | Updates are signature checked and cannot go backwards. |
| SEC-20 | Upstream calls to mumble.info (usage report, crash report, version check, public server list) and plugin update downloads are removed. |
| SEC-21 | Members holding a sealed direct message cannot read it or learn its sender from it, and cannot alter it undetected. |

## Notes on the Mumble base

- Voice uses OCB2-AES128, a mode with published attacks. Upstream carries a
  countermeasure; keep it. In private groups it sits inside TLS 1.3 (ARC-6).
  Public guest servers rely on it alone.
- Server settings: public registration off, unencrypted ping replies off on
  private servers, IP-based auto-ban off (all clients arrive from localhost;
  the agent does rate limiting).
- Build without Ice.

## Outbound connections

The complete list. Adding one needs a change here.

| Destination | Why | Can be turned off |
|---|---|---|
| Members' agents | The product | Local only mode limits to the local network |
| Router (PCP, NAT-PMP, UPnP) | Open a port | Yes |
| STUN servers | Learn outside address | Yes |
| BitTorrent DHT | Find friends | Yes |
| Pinggy, Cloudflare | Tunnels | Off by default |
| github.com | Updates and optional tool downloads | Yes |

No analytics, no telemetry, no automatic crash upload. A "save diagnostics"
button writes a redacted file the user can choose to send.

## Release checklist

- [ ] Every SEC requirement has a passing test or a written manual check
- [ ] Fuzzers ran 24 hours without a crash
- [ ] No known high or critical issue in dependencies or in our review
- [ ] Traffic capture matches the outbound table
- [ ] Outside review done and findings handled
- [ ] Release key is offline and backed up
- [ ] Private vulnerability reporting enabled on the repository
