# M0 results

| # | Experiment | Tool checked | Real home networks |
|---|---|---|---|
| 1 | Direct QUIC | Virtual LAN | Passed, against a cloud server |
| 2 | Cloudflare quick tunnel | Local echo only | Passed |
| 3 | Lookup network | Private network on one PC | Passed once; 3-hour check not run |
| 4 | Hole punching | Two simulated NAT routers | Passed, against a cloud server |

**M0 closed on 2026-12-26.** **Exit test** ("added delay under 10 ms on a
LAN"): passed on a virtual LAN. It was not measured on a real one; the
developer accepted it, since home network ping is under 10 ms and QUIC added
under 1 ms in both runs. **Cloudflare tunnel:** go, as the fallback.

Left for later, if problems show up: hole punching between two homes, and the
lookup-network check after 3 hours.

## Home connection to a cloud server, 2026-12-26

One end was a Windows PC at home. The other appears to have been a cloud
server, judging by its addresses, so none of this is home to home yet.

- **Direct (1):** 30 s per stream. QUIC added 0.29 ms to the median round trip.

  | Stream | p50 ms | p95 ms | p99 ms | Jitter ms | Lost |
  |---|---|---|---|---|---|
  | QUIC | 45.06 | 54.11 | 66.01 | 3.78 | 0.1% of 1500 |
  | plain UDP | 44.77 | 53.02 | 66.50 | 3.54 | 0.0% of 1500 |

- **Cloudflare (2):** 30 s, quick tunnel, WebSocket.

  | p50 ms | p95 ms | p99 ms | Jitter ms | Lost |
  |---|---|---|---|---|
  | 52.56 | 60.94 | 89.22 | 4.10 | 0.0% of 1500 |

  That is about 7.5 ms more median round trip than the direct QUIC run, which
  was a separate run. The first attempt failed with `UnknownIssuer`: a DNS
  security control on the home network was blocking `cloudflared`'s tunnel
  addresses. With that fixed it connected, and the certificate came from Google
  Trust Services. Some members' networks will block the tunnel the same way, so
  the app has to say so (VOI-3).
- **Lookup network (3):** joined in 3.1 s, record found in 3.2 s.
- **Hole punching (4):** succeeded twice, with no port forwarding set up by
  hand. Both ends blocked all incoming connections. The home router kept one
  outside port for all destinations. A cloud server is still an easier partner
  than a second home router.

## Virtual network, 2026-12-23

Linux namespaces on one 4-core machine, no added delay or loss (the kernel had
no `netem`). `tests/netns_experiments.sh`, 60 s per stream. Round-trip times,
which include two passes through the QUIC layer in each direction of travel.

| Path | Stream | p50 ms | p95 ms | p99 ms | Jitter ms | Lost |
|---|---|---|---|---|---|---|
| Direct | QUIC | 0.62 | 0.83 | 1.00 | 0.11 | 0% of 3000 |
| Direct | plain UDP | 0.40 | 0.59 | 0.70 | 0.09 | 0% of 3000 |

QUIC added about 0.23 ms per round trip and no measurable jitter. This shows
the protocol's processing cost only; it says nothing about behaviour under
packet loss, on Wi-Fi or across the internet.

Hole punching succeeded between two Linux masquerading routers that drop
unsolicited traffic. These keep one outside port for all destinations, which
is the easy case. Routers that do not, and carrier-grade NAT, are expected to
fail.

## Not yet measured

- The 25-talker upload estimate in spec 04 (HST-1) needs a running server with
  many clients; it is not one of these four experiments.
- Delay added by the agent's local forwarding to the Mumble client, which
  comes with the agent in M1.
