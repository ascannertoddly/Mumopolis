# Changes to the imported Mumble code

Base: Mumble 1.6.x at `bfbb2fadf6587f829629f5ccb05e9d27ef3d4deb`. Every change is marked
`MUMOPOLIS:` in the file (ARC-9). Update with
`git subtree pull --prefix=mumble https://github.com/mumble-voip/mumble.git 1.6.x --squash`,
then compare `mumble/.gitmodules` with the root `.gitmodules`.

| File | Change | Why |
|---|---|---|
| `src/mumble/WebFetch.cpp` | `fetch` does nothing | SEC-20: update check, downloads and public server list |
| `src/mumble/Usage.cpp` | No usage report | SEC-20 |
| `src/mumble/PluginUpdater.cpp` | No plugin update check or download | SEC-20 |
| `src/murmur/Register.cpp` | No public server registration | SEC-20 |
| `src/mumble/CMakeLists.txt` | `crash-report` off by default | SEC-20 |

The disabled code is kept inside `#ifdef MUMOPOLIS_UPSTREAM_SERVICES`, which is
never defined, so that upstream changes still merge cleanly. The menus and
settings for these features are still shown and do nothing; they are removed
with the client screens in M1.
