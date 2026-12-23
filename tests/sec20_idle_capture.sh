#!/usr/bin/env bash
# SEC-20: an idle client and server send nothing to unlisted destinations.
# Runs both in a network namespace that has a default route and a DNS server
# address, so that any connection attempt puts a packet on the wire, and fails
# if a single packet leaves. Needs root, iproute2, tcpdump, openssl.
# Usage: tests/sec20_idle_capture.sh <mumble build directory> [seconds]
set -euo pipefail
build=$(cd "${1:?usage: $0 <build dir> [seconds]}" && pwd)
seconds=${2:-60}
ns=mumo-sec20
work=$(mktemp -d)
pids=()
cleanup() {
	for p in "${pids[@]}"; do kill "$p" 2>/dev/null || true; done
	wait 2>/dev/null || true
	ip netns del "$ns" 2>/dev/null || true
	rm -rf "/etc/netns/$ns" "$work"
}
trap cleanup EXIT

mkdir -p "/etc/netns/$ns"
echo "nameserver 10.99.0.1" >"/etc/netns/$ns/resolv.conf"
ip netns add "$ns"
in_ns() { ip netns exec "$ns" "$@"; }
in_ns sysctl -qew net.ipv6.conf.all.disable_ipv6=1 net.ipv6.conf.default.disable_ipv6=1 2>/dev/null || true
in_ns ip link set lo up
in_ns ip link add wan0 type veth peer name wan1
in_ns ip link set wan1 up
in_ns ip addr add 10.99.0.2/24 dev wan0
in_ns ip link set wan0 arp off up
in_ns ip route add default via 10.99.0.1

capture() {
	rm -f "$work/$1.pcap"
	ip netns exec "$ns" tcpdump -U -n -i wan0 -w "$work/$1.pcap" 2>"$work/tcpdump.log" &
	tcpdump_pid=$!
	pids+=("$tcpdump_pid")
	for _ in $(seq 50); do grep -q 'listening on' "$work/tcpdump.log" && return; sleep 0.1; done
	cat "$work/tcpdump.log" >&2
	exit 1
}
packets() { tcpdump -n -r "$work/$1.pcap" 2>/dev/null; }

# Control: prove that a lookup from inside the namespace is seen.
capture control
in_ns timeout 3 getent hosts control.example >/dev/null 2>&1 || true
sleep 1
kill "$tcpdump_pid"
wait "$tcpdump_pid" || true
[ -n "$(packets control)" ] || { echo "FAIL: capture does not see traffic" >&2; exit 1; }

# A certificate and finished audio wizard, so that the client reaches the point
# where upstream Mumble checks for updates and loads the public server list.
export HOME="$work/home" XDG_CONFIG_HOME="$work/home/config" XDG_DATA_HOME="$work/home/data"
export XDG_RUNTIME_DIR="$work/run" QT_QPA_PLATFORM=offscreen
mkdir -p "$HOME/certs" "$XDG_RUNTIME_DIR"
chmod 700 "$XDG_RUNTIME_DIR"
openssl req -x509 -newkey rsa:2048 -nodes -days 365 -subj "/CN=sec20" \
	-keyout "$work/key.pem" -out "$work/cert.pem" 2>/dev/null
openssl pkcs12 -export -inkey "$work/key.pem" -in "$work/cert.pem" \
	-passout pass: -out "$HOME/certs/MumbleAutomaticCertificateBackup.p12"
echo '{"settings_version": 1, "misc": {"audio_wizard_has_been_shown": true}}' >"$work/client.json"
printf 'database=%s\nport=64738\nbonjour=false\n' "$work/server.sqlite" >"$work/server.ini"

capture idle
ip netns exec "$ns" "$build/mumble-server" --foreground --ini "$work/server.ini" >"$work/server.log" 2>&1 &
server_pid=$!
ip netns exec "$ns" "$build/mumble" -m -c "$work/client.json" \
	--default-certificate-dir "$HOME/certs" >"$work/client.log" 2>&1 &
client_pid=$!
pids+=("$server_pid" "$client_pid")
sleep "$seconds"
for name in server client; do
	pid_var=${name}_pid
	kill -0 "${!pid_var}" 2>/dev/null || { echo "FAIL: $name exited early" >&2; cat "$work/$name.log" >&2; exit 1; }
done
kill "$tcpdump_pid"
wait "$tcpdump_pid" || true

echo "--- client log"; tail -n 20 "$work/client.log"
if [ -n "$(packets idle)" ]; then
	echo "FAIL: SEC-20, packets left an idle client and server:" >&2
	packets idle >&2
	exit 1
fi
echo "PASS: SEC-20, no packets left in $seconds seconds"
