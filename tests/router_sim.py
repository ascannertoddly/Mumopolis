#!/usr/bin/env python3
"""Two real agents on either side of a simulated home router.

Network namespaces make the host's PC, its router (NAT, with or without
miniupnpd) and "the internet", where stand-ins for api.ipify.org, a STUN server
and the lookup network live. The friend is either on the internet itself or
behind a second router. Covers CON-2 steps 3 and 4, CON-4, CON-11 to CON-13,
CON-15, CON-16 and INV-2.

Needs root, iproute2, nftables and miniupnpd-nftables. Linux only.
Usage: sudo tests/router_sim.py <mumo-agent> <mumble-server> <lookup_nodes>
where lookup_nodes is built by `cargo build -p mumo-agent --examples`.
"""

import json
import os
import queue
import shutil
import subprocess
import sys
import tempfile
import threading
import time

HOST, ROUTER, INET = "mumo-host", "mumo-router", "mumo-inet"
FRIEND, ROUTER2 = "mumo-friend", "mumo-router2"
LAN_PC, LAN_ROUTER = "192.168.50.2", "192.168.50.1"
FRIEND_PC, FRIEND_ROUTER = "192.168.60.2", "192.168.60.1"
# Public-looking addresses that exist only inside these namespaces.
WAN_ROUTER, INTERNET = "11.0.0.1", "11.0.0.2"
WAN_ROUTER2, INTERNET2 = "12.0.0.1", "12.0.0.2"
WAN_MOVED = "11.0.0.77"
SERVICE = f"http://{INTERNET}:8080"
STUN = f"{INTERNET}:3478"
ENTRY = f"{INTERNET}:6881"

ADDRESS_SERVICE = """
import http.server
class Answer(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.end_headers()
        self.wfile.write(self.client_address[0].encode())
    def log_message(self, *args):
        pass
http.server.ThreadingHTTPServer(("0.0.0.0", 8080), Answer).serve_forever()
"""

STUN_SERVICE = """
import socket, struct
s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
s.bind(("%s", 3478))
while True:
    data, (ip, port) = s.recvfrom(1500)
    if len(data) >= 20 and data[:2] == b"\\x00\\x01":
        hidden = bytes(a ^ b for a, b in zip(socket.inet_aton(ip), data[4:8]))
        seen = struct.pack("!HHBBH", 0x20, 8, 0, 1, port ^ 0x2112) + hidden
        s.sendto(struct.pack("!HH", 0x101, len(seen)) + data[4:20] + seen,
                 (ip, port))
""" % INTERNET

# A home router that says nothing to strangers. Without this, the simulated one
# answers them and remembers where their packets went.
DROP_STRANGERS = """
table inet shield {
    chain input {
        type filter hook input priority 0;
        iifname "wan0" ct state established,related accept
        iifname "wan0" drop
    }
}
"""

# Completes TLS with the voice server through the agents' tunnel.
VOICE_CHECK = """
import hashlib, socket, ssl, sys
context = ssl._create_unverified_context()
with socket.create_connection((sys.argv[1], int(sys.argv[2])), 20) as tcp:
    with context.wrap_socket(tcp) as tls:
        seen = hashlib.sha256(tls.getpeercert(True)).hexdigest()
assert seen == sys.argv[3].replace(":", "").lower(), "wrong certificate"
"""


def run(*command):
    subprocess.run(command, check=True)


def inside(namespace, *command):
    run("ip", "netns", "exec", namespace, *command)


def nft(rules, router=ROUTER):
    subprocess.run(
        ["ip", "netns", "exec", router, "nft", "-f", "-"],
        input=rules, text=True, check=True,
    )


class Lab:
    def __init__(self, work, router, friend_at_home=False, drops=True):
        """`router` is "upnp", "natpmp" or "none". `drops` is whether the
        routers ignore strangers in silence."""
        self.work = work
        self.processes = []
        self.remove()
        for namespace in (HOST, ROUTER, INET):
            run("ip", "netns", "add", namespace)
            inside(namespace, "ip", "link", "set", "lo", "up")
        self.cable(HOST, "eth0", LAN_PC, ROUTER, "lan0", LAN_ROUTER)
        self.cable(ROUTER, "wan0", WAN_ROUTER, INET, "eth0", INTERNET)
        inside(HOST, "ip", "route", "add", "default", "via", LAN_ROUTER)
        inside(ROUTER, "sysctl", "-qw", "net.ipv4.ip_forward=1")
        nft("""
table inet filter {
    chain forward {
        type filter hook forward priority 0; policy drop;
        ct state established,related accept
        ct status dnat accept
        iifname "lan0" accept
        jump miniupnpd
    }
    chain miniupnpd {}
    chain prerouting {
        type nat hook prerouting priority -100;
        jump prerouting_miniupnpd
    }
    chain postrouting {
        type nat hook postrouting priority 100;
        jump postrouting_miniupnpd
        oifname "wan0" masquerade
    }
    chain prerouting_miniupnpd {}
    chain postrouting_miniupnpd {}
}
""")
        if router != "none":
            self.start_miniupnpd(router)
        self.friend = INET
        if friend_at_home:
            self.second_home()
            # Two homes are many routers apart. This one counts for several, so
            # that packets sent only a few hops do not arrive.
            inside(INET, "iptables", "-t", "mangle", "-A", "PREROUTING",
                   "-j", "TTL", "--ttl-dec", "3")
        if drops:
            nft(DROP_STRANGERS, ROUTER)
            if friend_at_home:
                nft(DROP_STRANGERS, ROUTER2)
        self.spawn(INET, sys.executable, "-c", ADDRESS_SERVICE)
        self.spawn(INET, sys.executable, "-c", STUN_SERVICE)
        self.spawn(INET, LOOKUP, INTERNET, "6881")
        time.sleep(2)

    def second_home(self):
        self.friend = FRIEND
        for namespace in (FRIEND, ROUTER2):
            run("ip", "netns", "add", namespace)
            inside(namespace, "ip", "link", "set", "lo", "up")
        self.cable(FRIEND, "eth0", FRIEND_PC, ROUTER2, "lan0", FRIEND_ROUTER)
        self.cable(ROUTER2, "wan0", WAN_ROUTER2, INET, "eth1", INTERNET2)
        inside(FRIEND, "ip", "route", "add", "default", "via", FRIEND_ROUTER)
        inside(ROUTER2, "ip", "route", "add", "default", "via", INTERNET2)
        inside(ROUTER, "ip", "route", "add", "default", "via", INTERNET)
        inside(ROUTER2, "sysctl", "-qw", "net.ipv4.ip_forward=1")
        inside(INET, "sysctl", "-qw", "net.ipv4.ip_forward=1")
        nft("""
table inet filter {
    chain forward {
        type filter hook forward priority 0; policy drop;
        ct state established,related accept
        iifname "lan0" accept
    }
    chain postrouting {
        type nat hook postrouting priority 100;
        oifname "wan0" masquerade
    }
}
""", ROUTER2)

    def move_host(self):
        """The internet provider gives the host's home another address."""
        inside(ROUTER, "ip", "addr", "del", f"{WAN_ROUTER}/24", "dev", "wan0")
        inside(ROUTER, "ip", "addr", "add", f"{WAN_MOVED}/24", "dev", "wan0")
        inside(ROUTER, "ip", "route", "replace", "default", "via", INTERNET)

    @staticmethod
    def cable(a, a_name, a_ip, b, b_name, b_ip):
        run("ip", "link", "add", a_name, "netns", a, "type", "veth",
            "peer", "name", b_name, "netns", b)
        for namespace, name, address in ((a, a_name, a_ip), (b, b_name, b_ip)):
            inside(namespace, "ip", "addr", "add", f"{address}/24", "dev", name)
            inside(namespace, "ip", "link", "set", name, "up")

    def start_miniupnpd(self, kind):
        yes = lambda on: "yes" if on else "no"
        config = os.path.join(self.work, "miniupnpd.conf")
        with open(config, "w") as f:
            f.write(
                f"ext_ifname=wan0\nlistening_ip=lan0\n"
                f"enable_upnp={yes(kind == 'upnp')}\n"
                f"enable_natpmp={yes(kind == 'natpmp')}\n"
                f"secure_mode=yes\nsystem_uptime=yes\n"
                f"uuid=c9f5b335-942f-4e7f-a097-a428c2ded45f\n"
                f"upnp_table_name=filter\nupnp_nat_table_name=filter\n"
                f"upnp_forward_chain=miniupnpd\n"
                f"upnp_nat_chain=prerouting_miniupnpd\n"
                f"upnp_nat_postrouting_chain=postrouting_miniupnpd\n"
                f"allow 1024-65535 192.168.50.0/24 1024-65535\n"
                f"deny 0-65535 0.0.0.0/0 0-65535\n"
            )
        self.spawn(ROUTER, "miniupnpd", "-d", "-f", config,
                   "-P", os.path.join(self.work, "miniupnpd.pid"))

    def forward_by_hand(self, port):
        """The rule a person types into their router's settings page."""
        nft(f'add rule inet filter prerouting iifname "wan0" udp dport {port} '
            f"dnat ip to {LAN_PC}:{port}\n")

    def spawn(self, namespace, *command):
        log = open(os.path.join(self.work, f"{namespace}-{len(self.processes)}.log"), "w")
        process = subprocess.Popen(
            ["ip", "netns", "exec", namespace, *command], stdout=log, stderr=log)
        self.processes.append(process)
        return process

    def remove(self):
        for process in self.processes:
            process.terminate()
        for process in self.processes:
            process.wait(timeout=10)
        self.processes = []
        for namespace in (HOST, ROUTER, INET, FRIEND, ROUTER2):
            subprocess.run(["ip", "netns", "del", namespace], stderr=subprocess.DEVNULL)


class Agent:
    def __init__(self, lab, namespace, name, *arguments):
        self.name = name
        self.seen = []
        self.latest = {}
        self.events = queue.Queue()
        self.process = subprocess.Popen(
            ["ip", "netns", "exec", namespace, AGENT,
             "--data", os.path.join(lab.work, name), "--ip-service", SERVICE,
             "--stun", STUN, "--dht-entry", ENTRY, *arguments],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        threading.Thread(target=self.read, daemon=True).start()
        self.wait("ready")

    def read(self):
        for line in self.process.stdout:
            event = json.loads(line)
            self.latest[event["event"]] = event
            self.events.put(event)

    def send(self, cmd, **fields):
        self.process.stdin.write(json.dumps({"cmd": cmd, **fields}) + "\n")
        self.process.stdin.flush()

    def wait_seen(self, kind):
        """The last event of this kind, which may already have gone by."""
        return self.latest[kind]

    def wait(self, kind, when=lambda event: True, seconds=60):
        end = time.monotonic() + seconds
        while True:
            try:
                event = self.events.get(timeout=max(0, end - time.monotonic()))
            except queue.Empty:
                # Event names only: payloads hold invites and chat.
                raise AssertionError(
                    f"{self.name}: no '{kind}' event; saw {self.seen[-15:]}") from None
            self.seen.append(event["event"])
            if event["event"] == kind and when(event):
                return event

    def stop(self):
        if self.process.poll() is None:
            self.send("quit")
            try:
                self.process.wait(timeout=15)
            except subprocess.TimeoutExpired:
                self.process.kill()


def host_a_group(lab, *arguments):
    host = Agent(lab, HOST, "host", "--server", SERVER, *arguments)
    host.send("create_group", group_name="Raid night", my_name="Ann")
    network = host.wait("network", lambda e: e["public_address"])
    assert network["public_address"] == WAN_ROUTER, "CON-4: wrong outside address"
    assert network["local_address"] == LAN_PC, "CON-15: wrong local address"
    host.send("invite")
    return host, network, host.wait("invite")["link"]


def join(host, friend, link):
    friend.send("join", link=link, my_name="Bob")
    code = friend.wait("waiting")["code"]
    pending = host.wait("pending", lambda e: e["people"])["people"][0]
    assert pending["code"] == code, "INV-2: the codes differ"
    host.send("approve", device=pending["device"])


def talk(host, friend, namespace=INET, text="hello", seconds=60):
    voice = friend.wait("voice", seconds=seconds)
    inside(namespace, sys.executable, "-c", VOICE_CHECK, voice["address"],
           str(voice["port"]), voice["server_certificate"])
    host.send("chat", channel=0, text=text)
    friend.wait("chat", lambda e: e["text"] == text)


def router_opens_the_port(lab, friend):
    host, network, link = host_a_group(lab)
    try:
        assert network["router"] == "opened", f"router: {network['problem']}"
        assert not network["second_router"]
        join(host, friend, link)
        talk(host, friend)
    finally:
        host.stop()


def forwarded_by_hand(lab, friend):
    """No UPnP and no lookup network: joining fails with a reason, then a manual
    rule fixes it."""
    host, network, link = host_a_group(lab, "--no-lookup")
    try:
        assert network["router"] == "closed" and network["problem"], network["router"]
        friend.send("join", link=link, my_name="Bob")
        offline = friend.wait("offline")
        assert offline["reason"], "VOI-3: no reason given"

        # The failed group is listed, and can be removed and joined again.
        friend.send("retry")
        friend.wait("offline")
        lab.forward_by_hand(network["port"])
        friend.send("retry")
        code = friend.wait("waiting")["code"]
        pending = host.wait("pending", lambda e: e["people"])["people"][0]
        assert pending["code"] == code, "INV-2: the codes differ"
        host.send("approve", device=pending["device"])
        talk(host, friend)

        # The host says the forward works although it opened nothing itself.
        host.send("retry")
        host.wait("network", lambda e: e["friend_reached"])
    finally:
        host.stop()


def punched_between_two_homes(lab, friend):
    """No router opens anything. The two agents find each other through the
    lookup network and get through both routers (CON-2 step 4). Then the
    host's internet address changes and the friend finds it again."""
    host, network, link = host_a_group(lab)
    try:
        assert network["router"] == "closed", network["router"]
        join(host, friend, link)
        talk(host, friend, lab.friend)
        group = host.wait_seen("group")["group"]

        host.stop()
        lab.move_host()
        host = Agent(lab, HOST, "host", "--server", SERVER)
        host.send("open", group=group)
        moved = host.wait("network", lambda e: e["public_address"])
        assert moved["public_address"] == WAN_MOVED, "the address did not change"
        friend.wait("offline", seconds=60)
        talk(host, friend, lab.friend, "found you", seconds=180)
    finally:
        host.stop()


def cannot_get_in_without_the_lookup_network(lab, friend):
    """The control for the case above: the routers really do keep strangers
    out."""
    host, _, link = host_a_group(lab, "--no-lookup")
    try:
        friend.send("join", link=link, my_name="Bob")
        friend.wait("offline")
    finally:
        host.stop()


def main():
    global AGENT, SERVER, LOOKUP
    AGENT, SERVER, LOOKUP = (os.path.abspath(path) for path in sys.argv[1:4])
    two_homes = {"friend_at_home": True}
    remembering = {"friend_at_home": True, "drops": False}
    scenarios = [
        ("router opens the port by UPnP", "upnp", {}, router_opens_the_port, ()),
        ("router opens the port by NAT-PMP or PCP", "natpmp", {},
         router_opens_the_port, ()),
        ("port forwarded by hand after a failed join", "none", {},
         forwarded_by_hand, ("--no-lookup",)),
        ("two closed routers keep a friend out", "none", two_homes,
         cannot_get_in_without_the_lookup_network, ("--no-lookup",)),
        ("hole punched through two routers, host moves", "none", two_homes,
         punched_between_two_homes, ()),
        ("the same with routers that remember strangers", "none", remembering,
         punched_between_two_homes, ()),
    ]
    only = sys.argv[4:]
    failed = 0
    for title, router, options, scenario, friend_arguments in scenarios:
        if only and not any(word in title for word in only):
            continue
        work = tempfile.mkdtemp(prefix="mumo-router-")
        lab = friend = None
        try:
            lab = Lab(work, router, **options)
            friend = Agent(lab, lab.friend, "friend", *friend_arguments)
            start = time.monotonic()
            scenario(lab, friend)
            print(f"PASS: {title} ({time.monotonic() - start:.0f} s)", flush=True)
        except Exception as error:
            failed += 1
            print(f"FAIL: {title}: {error}", flush=True)
        finally:
            if friend:
                friend.stop()
            if lab:
                lab.remove()
            shutil.rmtree(work, ignore_errors=True)
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
