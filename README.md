# Mumopolis

Privacy-focused, peer-to-peer voice and text chat for gaming groups, built on
[Mumble](https://www.mumble.info/). One of the friends in the group hosts it
from home; no hosted server of our own is involved.

**Status:** early development (M0 finished, M1 next). There is nothing to install yet.

## Building on Linux

Install [Mumble's build dependencies](mumble/docs/dev/build-instructions/build_linux.md), then:

```sh
git submodule update --init --recursive
cmake -S mumble -B build/mumble -G Ninja -Dice=OFF -Dzeroconf=OFF -Doverlay-xcompile=OFF
cmake --build build/mumble
(cd agent && cargo test)
```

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
