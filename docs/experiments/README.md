# M0 connection experiments

The plan's six experiments use one test program, `mumo-probe`
(`agent/experiments`). It sends made-up packets the size and pace of Mumble
voice (100 bytes every 20 ms), never audio. Results are in
[results.md](results.md).

## Getting it

Download `mumo-probe-windows` from the newest "Connection test program" run on
the repository's Actions tab and unzip it. Windows may warn that it is
unsigned. It may also ask to allow it through the firewall: allow it on the
networks you are testing. Open a terminal in the folder.

The codes it prints contain your public IP address. Send them only to the
person testing with you, and do not paste them into the results.

Two roles below: **A** (at home, plays the host) and **B** (a friend at
another home).

## 1. Direct voice path

- A: `mumo-probe listen`. To be reachable from outside, A's router must
  forward UDP 47800 and 47801 to this PC (the app will do this itself later).
- B: `mumo-probe call <code>`

Then repeat with B on A's own home network.

## 2. Through a relaying third PC

A third tester **C**, whom B can reach, with UDP 47900 and 47901 forwarded:

- C: `mumo-probe relay --port 47900 <A address>:47800`, and in a second window
  `mumo-probe relay --port 47901 <A address>:47801`
- B: `mumo-probe call <code> --via <C address>:47900 --baseline <C address>:47901`

## 3. Cloudflare quick tunnel

- Install `cloudflared`: `winget install Cloudflare.cloudflared`
- A: `mumo-probe ws-listen`, then in a second window
  `cloudflared tunnel --url http://localhost:47810`
- B: `mumo-probe ws-call wss://<name>.trycloudflare.com <token>`

## 4. Pinggy tunnels

TCP:

- A: `mumo-probe ws-listen`, then
  `ssh -p 443 -R0:localhost:47810 tcp@a.pinggy.io`
- B: `mumo-probe ws-call ws://<host>:<port> <token>`

UDP needs Pinggy's own program, from their website:

- A: `mumo-probe listen`, then point a Pinggy UDP tunnel at `localhost:47800`
- B: `mumo-probe call <code> --via <host>:<port>`

For a plain UDP comparison, open a second UDP tunnel to `localhost:47801` and
add `--baseline <host>:<port>`.

Reconnect: leave one tunnel open past 60 minutes, start it again, and note how
long it takes and whether the address changed.

## 5. BitTorrent lookup network

- A: `mumo-probe dht publish` and leave it running
- B: `mumo-probe dht find <code>`, right away and again after 3 hours

## 6. Hole punching

No port forwarding for this one.

- A and B: `mumo-probe punch`, send each other the code, paste it, press Enter.

Note both routers' models and whether either home is on mobile or
satellite internet.
