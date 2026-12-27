# M0 connection experiments

The plan's four experiments use one test program, `mumo-probe`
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

## 2. Cloudflare quick tunnel

- Install `cloudflared`: `winget install Cloudflare.cloudflared`
- A: `mumo-probe ws-listen`, then in a second window
  `cloudflared tunnel --url http://localhost:47810`
- B: `mumo-probe ws-call wss://<name>.trycloudflare.com <token>`

`ws-call` prints who issued the certificate it was shown. If that names your
antivirus, router or internet provider, it is intercepting the connection; note
it in the results, then turn off its web scanning and run the test again.

## 3. BitTorrent lookup network

- A: `mumo-probe dht publish` and leave it running
- B: `mumo-probe dht find <code>`, right away and again after 3 hours

## 4. Hole punching

No port forwarding for this one.

- A and B: `mumo-probe punch`, send each other the code, paste it, press Enter.

Note both routers' models and whether either home is on mobile or
satellite internet.
