# Mumopolis

Privacy-focused, peer-to-peer voice and text chat for gaming groups, built on
[Mumble](https://www.mumble.info/). One of the friends in the group hosts it
from home. There are no accounts and no hosted server of our own.

**Status:** early test builds for Windows and desktop Linux. Expect bugs. The
packages are not signed. Linux test builds are on the
[Releases page](https://github.com/ascannertoddly/Mumopolis/releases).

## What works

- Voice with Mumble's audio features, and temporary text chat that is end to
  end encrypted
- Invite links, with the host approving each person
- Connecting between homes without forwarding a port in most cases, with an
  optional Cloudflare tunnel where that is not enough
- A hosted group stays up while the app is open

Not yet built: saved chat history, another PC taking over when the host leaves,
and other platforms than Windows and Linux. See [docs/PLAN.md](docs/PLAN.md).

## Privacy, in short

- No analytics, telemetry or automatic crash upload.
- Friends in your group can see your internet address. Voice is encrypted on
  the network, but the friend who hosts could technically listen to it.
- To connect friends, the app contacts api.ipify.org, public STUN servers run
  by Google and Cloudflare, and the public BitTorrent lookup network. It uses a
  Cloudflare tunnel only if you turn it on. "Only connect on my home network"
  turns all of this off. The full list is in
  [spec 08](docs/specs/08-security.md).

## Trying it

[docs/try-it.md](docs/try-it.md) walks through installing and testing on two
PCs. The Windows installer comes from the "Windows build" workflow, and the
Linux packages from the "Linux packages" workflow.

## Building

On Linux, install
[Mumble's build dependencies](mumble/docs/dev/build-instructions/build_linux.md),
then:

```sh
git submodule update --init --recursive
cmake -S mumble -B build/mumble -G Ninja -Dice=OFF -Dzeroconf=OFF -Doverlay-xcompile=OFF
cmake --build build/mumble
(cd agent && cargo test)
```

The Windows build and installer are in
[.github/workflows/windows.yml](.github/workflows/windows.yml), and the Linux
packages in [installer/linux/build.sh](installer/linux/build.sh).

## Where to start

| Document | Contents |
|---|---|
| [docs/PLAN.md](docs/PLAN.md) | Milestones, security gates, risks |
| [docs/DECISIONS.md](docs/DECISIONS.md) | What was decided and why |
| [docs/specs/](docs/specs/) | Component specifications |
| [SECURITY.md](SECURITY.md) | Reporting a vulnerability |

## License

BSD-3-Clause, see [LICENSE](LICENSE). Mumble and other notices are in
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md). Mumopolis is not affiliated
with or endorsed by the Mumble project.
