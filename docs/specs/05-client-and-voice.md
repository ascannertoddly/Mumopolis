# 05. Client and voice

## Keep every Mumble audio feature

Test each against the upstream client before release:

- Opus; push to talk, voice activity and continuous transmission; shortcuts
- Echo cancellation, RNNoise and Speex noise suppression, automatic gain
- Jitter buffer and delay settings, loopback test, audio setup wizard
- Per-user volume and local mute; priority speaker, whisper and shout
- Positional audio, recording (with the on-screen notice to others), text to
  speech, attenuation of other apps
- Channels, permissions, groups, kick and ban, listen-only channel listening

## Changes

- **VOI-1** (automatic mode: a later milestone) Voice starts at 40 kbit/s and
  20 ms per packet. Automatic mode
  steps between 24 and 96 kbit/s using packet loss and the host's upload
  headroom. Manual mode is available. The host caps per-user bandwidth.
- **VOI-2** The in-game overlay and third-party plugins are off by default:
  both load code into processes, and game anti-cheat tools may object.
- **VOI-3** The client shows who is hosting, how you are connected (direct,
  tunnel) and why something is failing, in plain words.
- **VOI-4** The first time the window is closed, the app asks whether to keep
  running in the tray. Kept running, chat, voice and hosting carry on. Tray
  menu: show or hide, mute, deafen, pause hosting, quit. "Start with Windows",
  on the setup screen and in Hosting options, starts it hidden in the tray.
  Signing out or shutting down quits it.
- **VOI-5** Recording stays announced to everyone, as upstream.
- **VOI-6** Hide or remove the public server browser and manual certificate
  screens, which non-technical users do not need.
- **VOI-7** Use the Mumopolis name and icon, not Mumble's, and credit Mumble in
  the About dialog.

## Who may do what on a group's voice server

- **VOI-8** The server lets on only connections its agent vouches for. The agent
  tells it which member each one is, from the device keys it has already
  checked, so no member has to be believed. Each member is registered at once,
  under the name the group knows them by. A direct connection to the server is
  refused even with its password, and so is SuperUser.
- **VOI-9** The group's creator and admins are the server's admins: they make
  permanent channels, edit permissions, move, kick and ban. Members make only
  temporary channels. "Make admin" in the member list takes effect within
  seconds, without reconnecting. Hosting gives no rights of its own, so a
  friend who lends a PC gains none.
- **VOI-10** Another admin cannot kick or ban the creator, and no permission
  rule can lock the creator out (GRP-2).
- **VOI-11** A ban is of one person's certificate, never of an address: every
  member reaches the server from the host's own PC. Removing someone from the
  group also removes their registration.

## Chat window

- **UI-1** Chat is part of the main window. The list of channels and private
  chats is a column on the right, the messages fill the space to its left.
- **UI-2** "Pop out chat" moves all chats into their own window. Closing it
  keeps the app running, and the menu brings it back.
- **UI-3** Settings and things rarely used are in menus, leaving the window for
  chatting and voice. The limit for waiting messages is under advanced settings.
- **UI-4** Chat settings offer a text size for permanent chat: messages and the
  box they are typed in. The emoji picker shows emoji a quarter larger than the
  rest of the app's text.
