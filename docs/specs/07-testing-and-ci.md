# 07. Testing, linting and CI

## Tests

| Level | What |
|---|---|
| Unit | Agent logic, crypto formats, membership merge, election |
| Property | Membership and chat sync converge for any order of delivery |
| Fuzz | Invite links, address records, agent protocol, chat events, database copies, client-agent messages |
| Multi-node | Several agents and servers in Linux network namespaces with NAT, loss and delay; failover and recovery; three groups on one PC; lending with every permission combination |
| Upstream | Mumble's own test suite |
| End to end | Windows install, wizard, join and talk; upgrade and uninstall |
| Manual | Audio quality, real routers, non-technical testers |

## Lint

`cargo fmt --check`, `cargo clippy -D warnings`, `cargo deny`, Mumble's
`clang-format` and `cppcheck` on changed C++, `clang-tidy` on new C++ files,
`shellcheck` on scripts, `actionlint` on workflows, `gitleaks` for secrets.

## GitHub Actions

- **CI-1** Every push: a quick Linux job (lint, agent tests, scans).
- **CI-2** Server and client build and tests on Linux when `mumble/` changes
  and on merges to main.
- **CI-3** Windows build and installer: manual trigger, merge to main, or a
  pull request labelled `build-windows`. A manual run on main with "publish"
  ticked posts a test pre-release after the build and its checks pass. A manual
  run on main with "publish_run" posts the installer an earlier run made, the
  one people tested, if main still holds the same code.
- **CI-4** `concurrency` per branch with `cancel-in-progress`. Release jobs are
  never cancelled.
- **CI-5** Cache Cargo, vcpkg or Mumble's prebuilt environment, and compiler
  output, keyed on lock files.
- **CI-6** `timeout-minutes` on every job: 15 for quick, 90 for Windows.
- **CI-7** Test builds expire after 14 days (`retention-days`), the Windows
  installer after 60, so that a tested one can still be published. Keep the
  last 3 pre-releases; keep all full releases.
- **CI-8** Workflows default to `permissions: contents: read`, pin actions to
  commit hashes, and give no secrets to pull requests from forks.
- **CI-9** Add the workflows when there is code to run them (M0).
- **CI-10** While the experiments last, a push that changes `agent/` also
  builds the test program for Windows.
- **CI-11** Linux packages (INS-10 to INS-13): manual trigger, merge to main,
  or a pull request labelled `build-linux`. A manual run on main with
  "publish" ticked posts a test pre-release after every package check passes.
