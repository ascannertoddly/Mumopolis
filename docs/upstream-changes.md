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
| `src/mumble/CMakeLists.txt` | Build the files in `src/mumble/mumopolis/`, the chat ones outside the unity build | ARC-1 |
| `src/mumble/main.cpp` | Start the agent instead of the server list; no certificate wizard; accept `mumopolis://` | ARC-1, INV-1, VOI-6 |
| `src/mumble/MainWindow.cpp`, `.h` | Connect to the agent's port; hide the text box; window name | ARC-4, SEC-7, VOI-7 |
| `src/mumble/ServerHandler.cpp` | Require the server certificate the agent names; send no text messages | ARC-4, SEC-7 |
| `src/mumble/MainWindow.cpp` | Hide Connect, favourites, certificate wizard, version check and Send Message; open invite links | VOI-6, INV-1, SEC-7 |
| `src/mumble/MainWindow.cpp` | Tell the group panel when voice disconnects, for its Connect button | VOI-6 |
| `src/mumble/MainWindow.cpp` | "Change Avatar" and "Remove Avatar" go through the agent, so chat and voice show the same picture | CHT-12 |
| `src/mumble/SocketRPC.cpp` | Pass `mumopolis://` links to the running app | INV-1 |
| `src/mumble/About.cpp`, `main.cpp` | Our name, crediting Mumble | VOI-7 |
| `src/mumble/main.cpp` | `--mumopolis-uninstall` asks whether to delete keys and groups | INS-4 |
| `src/mumble/mumble.qrc`, `CMakeLists.txt`, `mumble.rc.in`; new `icons/mumopolis.*` | Our icon and program name | VOI-7 |
| `src/mumble/PipeWire.cpp` | No abort when sound is stopped as soon as it starts | QA |
| `src/mumble/AudioConfigDialog.cpp` | No crash in Settings when there is no audio system | VOI-3 |
| `src/mumble/main.cpp` | `MUMOPOLIS_CHECK_DIALOGS` opens every dialog and exits, for CI | QA |
| `src/mumble/main.cpp` | Our own application name, single-instance channel, D-Bus name and certificate backup file | INS-9 |
| `src/mumble/Global.cpp`, `Database.cpp` | Never move or open Mumble's files | INS-9 |
| `src/mumble/os_win.cpp`, `os_early_win.cpp`, `mumble.rc.in` | Our own taskbar identity, registry key and file name | INS-9 |
| `src/mumble/MainWindow.cpp` | No `mumble://` entries in the Windows jump list | INS-9 |
| `src/murmur/Messages.cpp`; new `Mumopolis.cpp`, `.h` | Members are who the agent says they are, and are registered | VOI-8 |
| `src/Group.cpp`, `src/ACL.cpp`, `src/murmur/ServerUser.h` | The group's admins are server admins; the creator cannot be locked out | VOI-9, VOI-10 |
| `src/murmur/Messages.cpp`, `Server.cpp` | No kick or ban of the creator; no address bans between agent and server | VOI-10, VOI-11 |
| `src/murmur/Server.cpp`, `.h`, `CMakeLists.txt` | Read the agent's member list; build it | VOI-8 |
| `src/murmur/Messages.cpp`, `Server.cpp`, `.h` | Comments and channel descriptions have the picture length limit | SEC-7, A37 |

`src/mumble/mumopolis/` is new code of ours. Without the agent program beside
it, the client behaves as Mumble does.

The disabled code is kept inside `#ifdef MUMOPOLIS_UPSTREAM_SERVICES`, which is
never defined, so that upstream changes still merge cleanly. The menus and
settings for these features are still shown and do nothing; they are removed
with the client screens in M1.
