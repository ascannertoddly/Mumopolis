# 02. Connectivity and finding each other

## User choice

- **CON-1** Settings offer: Automatic (default), Cloudflare, or Local network
  only. "Local only" opens no router port, publishes nothing and
  starts no tunnel.

## Order tried in Automatic

- **CON-2** 1) local network, 2) IPv6 direct, 3) IPv4 with a port opened by
  PCP, NAT-PMP or UPnP, 4) UDP hole punching, coordinated by a member both can
  reach, 5) relay through a reachable member, 6) a tunnel the user has turned
  on. Several are probed at once and the best working one wins.
- **CON-3** One UDP port per PC (random, remembered), plus the same TCP number
  for ARC-8. Router mappings are leases, renewed while running and removed on
  exit.
- **CON-4** Public STUN servers report this PC's outside address. The list is
  configurable. They learn the IP address only.
- **CON-5** Reachability from outside is tested by another member. With none
  online it is shown as "not yet known".

## Friend relay

- **CON-6** A relay forwards packets between two members' agents. The QUIC
  session runs end to end between those two, so the relay cannot read or
  change voice or text. It sees addresses, timing and volume. Mumble's own
  voice encryption remains inside.
- **CON-7** Relaying is on by default, members only, with a bandwidth cap and
  a switch to turn it off.

## Tunnels

Cloudflare is the only tunnel (D14). It carries HTTP and WebSocket for public
addresses and no public UDP, so voice through it uses TCP mode, with more delay
and jitter under packet loss. Friends need no extra software (ARC-8). A quick
tunnel's address changes each time; it is meant for testing, allows 200
concurrent requests and has no uptime promise. A stable address needs a
Cloudflare account and a domain.

- **CON-9** Cloudflare: detect `cloudflared`; if missing, offer "Install it
  for me" (using `winget`, or the official download with its signature
  checked) and a link to Cloudflare's instructions. Support quick tunnels and
  a user-supplied named-tunnel token, stored encrypted.
- **CON-10** When a tunnel address changes, sign and publish the new one
  (below) and reconnect automatically.
- **CON-14** The tunnel's TLS certificate is checked against the public
  authorities and the operating system's store, so that PCs with web scanning
  software can connect. The connection between agents inside it (ARC-8) is what
  protects the content.

## Finding friends again

- **CON-11** Each agent publishes a signed address record: device ID, addresses
  and tunnel URLs, host claim, sequence number, expiry.
- **CON-12** Sources, in order: a) last known addresses, stored locally,
  b) records passed on by any member already reached, c) local network
  discovery (mDNS with a rotating, unlinkable name), d) the BitTorrent DHT,
  e) a "reconnect link" an admin can send by hand.
- **CON-13** DHT records use BEP 44 mutable items. The signing key and record
  names are derived from a group rendezvous secret, the value is encrypted and
  at most 1000 bytes, and the inner record is signed by the device key. The
  secret changes when a member is removed. Republish at least hourly, because
  items can expire after 2 hours.

### Alternatives compared

| Method | For | Against |
|---|---|---|
| Stored and shared addresses, local discovery | No third party; instant | Fails if everyone's address changed |
| BitTorrent DHT (chosen fallback) | No server or account; large and long-lived | Uses public entry nodes; needs UDP; records expire; lookups take seconds; publisher IPs are visible |
| Our own directory server | Simple and fast | Breaks "no hosted server"; someone pays and runs it |
| Tor onion services | Stable address, works behind NAT, hides IP | TCP only, too slow for voice; adds a large component |
| Public message relays (for example Nostr) | Works where UDP is blocked | Depends on others' servers and their policies |

The DHT is the best fit as the last automatic step, not the first. If testing
shows networks that block it, add Tor or public relays for address records
only.

## Limits to state in the app

Hole punching does not work on every router. If no member can accept incoming
connections and no tunnel is on, members on different networks cannot connect.
