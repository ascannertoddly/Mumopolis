#!/usr/bin/env bash
# Runs mumo-probe on a virtual network: experiments 1 and 2 on one LAN, and
# experiment 5 between two masquerading (NAT) routers. These check the tool and
# the protocol cost; they do not replace measurements on real home networks.
# Needs root, iproute2, iptables, python3.
# Usage: tests/netns_experiments.sh <path to mumo-probe> [seconds]
set -euo pipefail
probe=$(realpath "${1:?usage: $0 <mumo-probe> [seconds]}")
seconds=${2:-30}
tests=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
spaces=(sw a b r na nb stun)
pids=()
cleanup() {
	for p in "${pids[@]}"; do kill "$p" 2>/dev/null || true; done
	wait 2>/dev/null || true
	for n in "${spaces[@]}"; do ip netns del "mumo-$n" 2>/dev/null || true; done
	rm -rf "$work"
}
trap cleanup EXIT

run() { ip netns exec "mumo-$1" "${@:2}"; }
link() { # link <ns> <ifname> <address> <peer ns> <peer ifname>
	ip link add "$2" netns "mumo-$1" type veth peer name "$5" netns "mumo-$4"
	run "$1" ip addr add "$3" dev "$2"
	run "$1" ip link set "$2" up
	run "$4" ip link set "$5" up
}
for n in "${spaces[@]}"; do
	ip netns add "mumo-$n"
	run "$n" ip link set lo up
done

# "Internet": one bridge with the two routers, the STUN host and, for the LAN
# tests, the three PCs.
run sw ip link add br0 type bridge
run sw ip link set br0 up
port() { run sw ip link set "$1" master br0; }
link a lan 10.50.0.1/24 sw pa; port pa
link b lan 10.50.0.2/24 sw pb; port pb
link r lan 10.50.0.3/24 sw pr; port pr

wait_for() { # wait_for <file> <pattern>
	for _ in $(seq 100); do grep -q "$2" "$1" 2>/dev/null && return; sleep 0.1; done
	echo "timed out waiting for $2" >&2
	cat "$1" >&2
	exit 1
}

run a "$probe" listen --no-stun >"$work/listen" 2>&1 &
pids+=($!)
wait_for "$work/listen" 'Press Ctrl+C'
code=$(grep -oE '[0-9a-f]{32}/[0-9a-f]{64}/\S+' "$work/listen")
# The address list holds the listener's LAN address only if it has a route.
code=${code%/*}/10.50.0.1:47800

echo "=== Experiment 1: direct, virtual LAN"
run b "$probe" call "$code" --seconds "$seconds" | grep -v Trying

echo "=== Experiment 2: through a relaying third PC"
run r "$probe" relay --port 47900 10.50.0.1:47800 >/dev/null &
pids+=($!)
run r "$probe" relay --port 47901 10.50.0.1:47801 >/dev/null &
pids+=($!)
sleep 0.5
run b "$probe" call "$code" --via 10.50.0.3:47900 --baseline 10.50.0.3:47901 --seconds "$seconds" | grep -v Trying

echo "=== Experiment 5: hole punching between two masquerading routers"
link na wan 192.0.2.1/24 sw pna; port pna
link nb wan 192.0.2.2/24 sw pnb; port pnb
link stun wan 192.0.2.10/24 sw pst; port pst
ip netns del mumo-a
ip netns del mumo-b
for n in a b; do
	ip netns add "mumo-$n"
	run "$n" ip link set lo up
	link "$n" eth0 "192.168.1.2/24" "n$n" lan
	run "n$n" ip addr add 192.168.1.1/24 dev lan
	run "$n" ip route add default via 192.168.1.1
	run "n$n" sysctl -qw net.ipv4.ip_forward=1
	run "n$n" iptables -t nat -A POSTROUTING -o wan -j MASQUERADE
	# Like a home router: unsolicited packets from outside are dropped.
	run "n$n" iptables -A INPUT -i wan -j DROP
	run "n$n" iptables -A FORWARD -i wan -m state ! --state ESTABLISHED,RELATED -j DROP
done
run stun python3 -I "$tests/stun_server.py" 3478 &
pids+=($!)
run stun python3 -I "$tests/stun_server.py" 3479 &
pids+=($!)
sleep 0.5
servers=192.0.2.10:3478,192.0.2.10:3479
for n in a b; do
	mkfifo "$work/in-$n"
	run "$n" "$probe" punch --stun "$servers" --seconds 10 <"$work/in-$n" >"$work/punch-$n" 2>&1 &
	pids+=($!)
done
exec 3>"$work/in-a" 4>"$work/in-b"
wait_for "$work/punch-a" 'Paste their code'
wait_for "$work/punch-b" 'Paste their code'
grep -oE '[0-9a-f]{32}/\S+' "$work/punch-b" >&3
grep -oE '[0-9a-f]{32}/\S+' "$work/punch-a" >&4
wait "${pids[-2]}" "${pids[-1]}"
grep -E 'Router|SUCCESS|FAILED' "$work/punch-a" "$work/punch-b" | sed "s|$work/||"
grep -q SUCCESS "$work/punch-a"
grep -q SUCCESS "$work/punch-b"
