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

- **VOI-1** Voice starts at 40 kbit/s and 20 ms per packet. Automatic mode
  steps between 24 and 96 kbit/s using packet loss and the host's upload
  headroom. Manual mode is available. The host caps per-user bandwidth.
- **VOI-2** The in-game overlay and third-party plugins are off by default:
  both load code into processes, and game anti-cheat tools may object.
- **VOI-3** The client shows who is hosting, how you are connected (direct,
  tunnel) and why something is failing, in plain words.
- **VOI-4** Closing the window keeps the agent in the tray (asked once). Tray
  menu: open, pause hosting, quit. "Start with Windows" is a wizard choice.
- **VOI-5** Recording stays announced to everyone, as upstream.
- **VOI-6** Hide or remove the public server browser and manual certificate
  screens, which non-technical users do not need.
- **VOI-7** Use the Mumopolis name and icon, not Mumble's, and credit Mumble in
  the About dialog.

## Chat window

- **UI-1** Chat is part of the main window. The list of channels and private
  chats is a column on the right, the messages fill the space to its left.
- **UI-2** "Pop out chat" moves all chats into their own window. Closing it
  keeps the app running, and the menu brings it back.
- **UI-3** Settings and things rarely used are in menus, leaving the window for
  chatting and voice. The limit for waiting messages is under advanced settings.
