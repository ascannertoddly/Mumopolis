#!/usr/bin/env python3
"""Minimal STUN binding server for the network-namespace tests only."""
import socket
import sys

COOKIE = bytes.fromhex("2112a442")
sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
sock.bind(("0.0.0.0", int(sys.argv[1])))
while True:
    data, (host, port) = sock.recvfrom(1024)
    if len(data) < 20 or data[:2] != b"\x00\x01" or data[4:8] != COOKIE:
        continue
    xport = bytes(a ^ b for a, b in zip(port.to_bytes(2, "big"), COOKIE))
    xip = bytes(a ^ b for a, b in zip(socket.inet_aton(host), COOKIE))
    attr = b"\x00\x20\x00\x08\x00\x01" + xport + xip
    sock.sendto(b"\x01\x01" + len(attr).to_bytes(2, "big") + data[4:20] + attr, (host, port))
