# 02. Connectivity and finding each other

## User choice

- **CON-1** Settings offer: Automatic (default), Cloudflare, or Local network
  only. "Local only" opens no router port, publishes nothing and
  starts no tunnel.

## Order tried in Automatic

- **CON-2** 1) local network, 2) IPv6 direct, 3) IPv4 with a port opened by
  PCP, NAT-PMP or UPnP, 4) UDP hole punching, coordinated through the lookup
  network, 5) a tunnel the host has turned on. Direct addresses are tried at
  once, the tunnel a few seconds later, and hole punching if neither has
  answered. The first that works wins.
- **CON-3** One UDP port per PC (random, remembered). Router mappings are leases, renewed while running and removed on
  exit.
- **CON-4** api.ipify.org, a web service that reports the caller's address and
  says it keeps no visitor information, is asked for this PC's outside IPv4
  address. Public STUN servers are the fallback when it does not answer. Both
  are configurable and learn the IP address only. Invites always carry the
  outside address with this PC's own port, as well as any port the router
  opened, so that a forward made by hand works.
- **CON-5** Reachability from outside is tested by another member. With none
  online it is shown as "not yet known". The host also tries its own outside
  address through the router. Success shows that the port is open. Failure
  proves nothing, because many routers cannot do this.
- **CON-15** The app says what it found and what to do about it: whether the
  router opened a port and if not why, which UDP port to forward to which local
  address, and whether a second router or the internet provider is in the way.
  "Check again" repeats the checks without restarting.
- **CON-16** Each new try to reach a host uses a new source port. A router that
  saw earlier tries go unanswered can otherwise keep refusing them after a port
  forward has been added.

## Hole punching

A member that cannot get through leaves a sealed record on the lookup network
saying where it is calling from, as a public STUN server sees it. The host
watches for these records: one place for the group's members and one for each
open invite. It then sends small packets from its own port to the caller's
addresses, so that its router lets the caller in. The first packets live only a
few hops: they open the host's router without reaching the caller's, because
some routers that receive an unasked packet then use another port for the same
peer. For the same reason the member takes a new port and waits a few seconds
before it tries. A call takes about half a minute.

## Tunnels

Cloudflare is the only tunnel (D14). It carries HTTP and WebSocket for public
addresses and no public UDP, so it carries the agents' packets over TCP
(ARC-8), with more delay and jitter in voice under packet loss. Friends need no extra software (ARC-8). A quick
tunnel's address changes each time; it is meant for testing, allows 200
concurrent requests and has no uptime promise. A stable address needs a
Cloudflare account and a domain.

- **CON-9** Cloudflare: detect `cloudflared`; if missing, offer "Install it
  for me" (using `winget`, or the official download with its signature
  checked) and a link to Cloudflare's instructions. Nothing is installed
  without that choice. Support quick tunnels and, after M1, a user-supplied
  named-tunnel token, stored encrypted (A22).
  A new tunnel's name takes a moment to appear in public DNS, and a resolver
  asked too soon can say for half an hour that it does not exist. The host
  therefore tells nobody the name until the name servers in charge of it have
  it. Only they are asked, because they remember nothing.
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

### Built in M1

Sources a) and d), and a new invite for e). A host publishes its record when it
changes and every half hour. Records older than two hours, or signed by a device
that is not a member's, are not used.

### Added in M3

Source b): the host sends every member the "next in line" list with addresses
(HST-18). Source c): the host announces itself over mDNS as
`<name>._mumopolis._udp.local`, where the name is made from the group's secret
and the hour, and members look for it before each try, in "Local network only"
mode too. Only a member's device key is accepted from whatever answers
(SEC-13).

## Limits to state in the app

Members do not relay for each other (D15). A lent PC (spec 09) hosts a server;
it does not relay between members. Hole punching does not work on every
router. If the host does not accept incoming connections from outside, a member
whose router defeats hole punching cannot join voice until a tunnel is on or
the host moves. That member still receives chat through any member they can
reach.
