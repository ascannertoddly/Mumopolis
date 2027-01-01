# 01. Architecture

## Components

```
        PC of a member                          PC of the current host
 +---------+   local   +-------+   QUIC    +-------+  localhost  +--------+
 | Client  |<--------->| Agent |<=========>| Agent |<----------->| Server |
 | (Mumble |           | (Rust)|  direct,  | (Rust)|             | (Murmur|
 |  fork)  |           +-------+     or    +-------+             |  fork) |
 +---------+               ^      tunnel                         +--------+
                           |  chat sync, membership, addresses
                           v
                      other members' agents
```

- **ARC-1** The client is Mumble's Qt client with new screens for groups,
  chat, invites and connection status. Audio code is left as upstream.
- **ARC-2** The agent owns identity, membership, discovery, connections,
  failover, chat storage and starting and stopping servers.
- **ARC-3** The server is Mumble's server, bound to `127.0.0.1`, with a random
  password given to members' clients by their agents. Only public guest
  servers listen on the network (spec 04).
- **ARC-4** The client always connects to a port on its own agent. The agent
  forwards to wherever the host is, so failover is a reconnect to the same
  local address. The server's TLS passes through unchanged and the client
  checks the certificate fingerprint named in the signed host record.
- **ARC-5** The client starts the agent and they talk over its standard input
  and output, one JSON message per line, so no other program can reach it. The
  background mode (VOI-4) keeps the client running in the tray, so this stays.
  If the agent is ever to outlive the client, this becomes a named pipe readable
  only by the current Windows user, with a per-launch token.

## Why a separate agent

The brief left open whether permanent chat belongs in the server or beside it.
Beside it: history has to exist on members who are not hosting, it has to
survive the host changing, the host must not read it, and the Mumble fork stays
small.

## Agent-to-agent protocol

- **ARC-6** QUIC with TLS 1.3. Both sides present device keys; a connection
  from a key that is not in the group's membership log is closed. The single
  exception is a join request carrying a valid invite (spec 03).
- **ARC-7** Voice datagrams use QUIC unreliable datagrams. Mumble's control
  stream and chat sync use separate QUIC streams.
- **ARC-8** Where only TCP gets through, agents carry their QUIC packets in a
  WebSocket, one packet per message, through the host's tunnel. The connection
  inside, and its authentication, are the same as over UDP.

## Repository layout

```
mumble/      imported upstream (git subtree)
agent/       Rust workspace: core (portable), windows (platform code), cli,
             and experiments (M0 test program)
installer/   Windows installer
tests/       multi-node tests
docs/        plan, decisions, specs, experiment results
```

- **ARC-9** Changes inside `mumble/` are marked `// MUMOPOLIS:` and listed in
  `docs/upstream-changes.md`. New client screens go in new files.
- **ARC-10** Portable logic lives in `agent/core` with no Windows calls.
  Windows specifics (key protection, firewall, autostart) sit behind traits.

## Room for a dedicated host (later)

- **ARC-11** Do not assume that a host is a person's Windows PC. `agent/core`
  must be able to run without a screen on Linux, hosting eligibility and chat
  keys must be separate permissions, and storing or forwarding encrypted data
  must not require the key to read it. PCs lent by friends rely on this
  (spec 09), and a dedicated host could serve a group the same way, without
  being able to read its text. It could still technically access voice until
  voice is end to end encrypted. The 25-member limit (GRP-4) is a
  policy value, not built into any format.

## Portability

Linux and macOS can reuse all three programs. iOS and Android reuse `agent/core` but need
new screens and audio integration. Do not copy code from existing GPL Android
Mumble clients into this BSD project. Phones never
host, because mobile systems stop background work.
