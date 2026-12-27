# M0 results

| # | Experiment | Tool checked | Real home networks |
|---|---|---|---|
| 1 | Direct QUIC | Virtual LAN | Passed, against a cloud server |
| 2 | Relay through a third PC | Virtual LAN | Not run |
| 3 | Cloudflare quick tunnel | Local echo only | **Failed to connect** (certificate error) |
| 4 | Lookup network | Private network on one PC | Passed once; 3-hour check not run |
| 5 | Hole punching | Two simulated NAT routers | Passed, against a cloud server |

**Exit test** ("added delay under 10 ms on a LAN"): passed on a virtual LAN,
still to be confirmed on a real one. **Go or no-go for the tunnel:** open.

## Home connection to a cloud server, 2026-12-26

One end was a Windows PC at home. The other appears to have been a cloud
server, judging by its addresses, so none of this is home to home yet.

- **Direct (1):** 30 s per stream. QUIC added 0.29 ms to the median round trip.

  | Stream | p50 ms | p95 ms | p99 ms | Jitter ms | Lost |
  |---|---|---|---|---|---|
  | QUIC | 45.06 | 54.11 | 66.01 | 3.78 | 0.1% of 1500 |
  | plain UDP | 44.77 | 53.02 | 66.50 | 3.54 | 0.0% of 1500 |

- **Relay (2):** not run.
- **Cloudflare (3):** `ws-call` stopped with `invalid peer certificate:
  UnknownIssuer`. The cause is not confirmed. The test program trusted only its
  built-in list of certificate authorities, so something on the home network
  that intercepts HTTPS (antivirus web scanning, or router or provider
  security) would produce this. It now also trusts the Windows store and names
  the certificate's issuer. Run it again.
- **Lookup network (4):** joined in 3.1 s, record found in 3.2 s.
- **Hole punching (5):** succeeded. The home router kept one outside port for
  all destinations. A cloud server is an easy partner.

## Virtual network, 2026-12-23

Linux namespaces on one 4-core machine, no added delay or loss (the kernel had
no `netem`). `tests/netns_experiments.sh`, 60 s per stream. Round-trip times,
which include two passes through the QUIC layer in each direction of travel.

| Path | Stream | p50 ms | p95 ms | p99 ms | Jitter ms | Lost |
|---|---|---|---|---|---|---|
| Direct | QUIC | 0.62 | 0.83 | 1.00 | 0.11 | 0% of 3000 |
| Direct | plain UDP | 0.40 | 0.59 | 0.70 | 0.09 | 0% of 3000 |
| Relayed | QUIC | 0.89 | 1.23 | 1.46 | 0.17 | 0% of 3000 |
| Relayed | plain UDP | 0.65 | 0.95 | 1.13 | 0.13 | 0% of 3000 |

QUIC added about 0.23 ms per round trip and no measurable jitter. This shows
the protocol's processing cost only; it says nothing about behaviour under
packet loss, on Wi-Fi or across the internet.

Hole punching succeeded between two Linux masquerading routers that drop
unsolicited traffic. These keep one outside port for all destinations, which
is the easy case. Routers that do not, and carrier-grade NAT, are expected to
fail.

## Not yet measured

- The 25-talker upload estimate in spec 04 (HST-1) needs a running server with
  many clients; it is not one of these five experiments.
- Delay added by the agent's local forwarding to the Mumble client, which
  comes with the agent in M1.
