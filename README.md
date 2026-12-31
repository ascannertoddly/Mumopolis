# Mumopolis

Privacy-focused, peer-to-peer voice and text chat for gaming groups, built on
[Mumble](https://www.mumble.info/). One of the friends in the group hosts it
from home. There are no accounts and no hosted server of our own.

**Status:** early test builds for Windows and desktop Linux. Expect bugs. The
packages are not signed.

## Download

| Your system | Download |
|---|---|
| Windows 10 or 11, 64-bit | [Mumopolis-0.1.70-x64.msi](https://github.com/ascannertoddly/Mumopolis/releases/download/windows-v0.1.70/Mumopolis-0.1.70-x64.msi) |
| Ubuntu, Debian, Mint | [mumopolis_0.1.20-1_amd64.deb](https://github.com/ascannertoddly/Mumopolis/releases/download/linux-v0.1.20/mumopolis_0.1.20-1_amd64.deb) |
| Fedora, openSUSE | [mumopolis-0.1.20-1.x86_64.rpm](https://github.com/ascannertoddly/Mumopolis/releases/download/linux-v0.1.20/mumopolis-0.1.20-1.x86_64.rpm) |
| Arch, Manjaro | [mumopolis-0.1.20-1-x86_64.pkg.tar.zst](https://github.com/ascannertoddly/Mumopolis/releases/download/linux-v0.1.20/mumopolis-0.1.20-1-x86_64.pkg.tar.zst) |
| Any of these Linux systems | [Mumopolis-0.1.20-x86_64.AppImage](https://github.com/ascannertoddly/Mumopolis/releases/download/linux-v0.1.20/Mumopolis-0.1.20-x86_64.AppImage) |

The Windows checksum is in the
[.sha256 file](https://github.com/ascannertoddly/Mumopolis/releases/download/windows-v0.1.70/Mumopolis-0.1.70-x64.msi.sha256),
and Linux checksums are in [SHA256SUMS](https://github.com/ascannertoddly/Mumopolis/releases/download/linux-v0.1.20/SHA256SUMS). Newer builds, if any,
are on the [Releases page](https://github.com/ascannertoddly/Mumopolis/releases). Everyone in a group should use builds
published at the same time, because older builds may not be able to talk to
newer ones. **Coming from an earlier test build?** Remove your test group and
make it again; old groups are not converted.

### Install on Windows

1. Optional check, in PowerShell: run
   `Get-FileHash .\Mumopolis-0.1.70-x64.msi` and compare the result with the
   `.sha256` file.
2. Run the installer. It is not signed yet, so Windows says it protected your
   PC. Choose **More info**, then **Run anyway**. Leave SmartScreen and your
   antivirus on. When the installer asks, choose **Proceed**.
3. Start **Mumopolis** from the Start menu and go through the sound setup.

The official Mumble client can stay installed. The two share nothing.

### Install on Linux

You need 64-bit desktop Linux from about 2022 on (glibc 2.35 or later): Ubuntu
or Mint based on 22.04 or later, Debian 12 or later, current Fedora, openSUSE
Tumbleweed or Arch. Debian 11, Ubuntu 20.04 and RHEL 9 are too old.

Check the download with `sha256sum --ignore-missing -c SHA256SUMS`, then:

| Your system | Command |
|---|---|
| Ubuntu, Debian, Mint | `sudo apt install ./mumopolis_*_amd64.deb` |
| Fedora | `sudo dnf install ./mumopolis-*.x86_64.rpm` |
| openSUSE | `sudo zypper install --allow-unsigned-rpm ./mumopolis-*.x86_64.rpm` |
| Arch, Manjaro | `sudo pacman -U mumopolis-*-x86_64.pkg.tar.zst` |
| AppImage | `chmod +x Mumopolis-*-x86_64.AppImage`, then run it |

Good to know on Linux:

- The packages are tested without sound hardware. Please report microphone or
  speaker problems.
- Your keys are protected only by file permissions. They are not encrypted.
- The AppImage installs nothing, so paste invite links into the app.
- A firewall must let Mumopolis accept UDP, or friends connect the slower way.
- On Wayland, push to talk may only work while the window is in front.

## Getting started

**To host a group:** enter your name, choose **Start a new group on this PC**,
then **Invite a friend** and send the link to one friend. Each link works once.

**To join:** enter your name, choose **Join a friend's group** and paste the
link. Read the six digits to the host, who compares them and chooses
**Let in**.

The group runs while Mumopolis is open on the host's PC. If a friend cannot get
in, the host can choose **Turn on Cloudflare tunnel** and send a new invite. On
Linux, install `cloudflared` yourself first. More detail and troubleshooting
are in [docs/try-it.md](docs/try-it.md).

## What works

- Voice with Mumble's audio features, and temporary text chat that is end to
  end encrypted
- Permanent chat channels, private group chats and direct messages, end to end
  encrypted and saved on your PC, with pictures, emoji, stickers, replies,
  reactions and mentions. Messages for someone who is away wait until they
  return
- Invite links, with the host approving each person
- Connecting between homes without forwarding a port in most cases, with an
  optional Cloudflare tunnel where that is not enough
- Friends finding the host again after its internet address changes

Not yet built: another PC taking over when the host leaves, lending a PC to a
friend's group, sending files other than pictures, and macOS, iOS and Android. See
[docs/PLAN.md](docs/PLAN.md).

## Privacy, in short

- No analytics, telemetry or automatic crash upload.
- Friends in your group can see your internet address. Voice is encrypted on
  the network, but the friend who hosts could technically listen to it.
- To connect friends, the app contacts api.ipify.org, public STUN servers run
  by Google and Cloudflare, and the public BitTorrent lookup network. It uses a
  Cloudflare tunnel only if you turn it on. "Only connect on my home network"
  turns all of this off. The full list is in
  [spec 08](docs/specs/08-security.md#outbound-connections).

## Reporting problems

Open an [issue](https://github.com/ascannertoddly/Mumopolis/issues) and say
what the group panel showed, what you clicked and roughly when. Do not post
invite links, or the files in `%APPDATA%\Mumopolis\Mumopolis` (on Linux,
`~/.local/share/Mumopolis`): they hold keys. Report security problems
privately, as [SECURITY.md](SECURITY.md) describes.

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
| [docs/try-it.md](docs/try-it.md) | Installing and testing on two PCs |
| [docs/upstream-changes.md](docs/upstream-changes.md) | What was changed in Mumble's code |
| [SECURITY.md](SECURITY.md) | Reporting a vulnerability |

## License

BSD-3-Clause, see [LICENSE](LICENSE). Mumble and other notices are in
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md). Mumopolis is not affiliated
with or endorsed by the Mumble project.
