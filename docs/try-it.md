# Trying the M1 test build

This is an early build for trying out. It has one fixed host, temporary chat
and no history yet (docs/PLAN.md).

## Install on Windows

1. Get `Mumopolis-<version>-x64.msi` and its `.sha256` file from the
   [Releases page](https://github.com/ascannertoddly/Mumopolis/releases), or from
   the Windows build of the branch you are testing.
2. Optional check, in PowerShell: `Get-FileHash .\Mumopolis-<version>-x64.msi`
   and compare it with the `.sha256` file.
3. Run it. The installer is not signed yet, so Windows says it protected your
   PC. Choose **More info**, then **Run anyway**. Leave SmartScreen and your
   antivirus on.
4. Start **Mumopolis** from the Start menu and go through the sound setup.

Both PCs need the same build. Older builds cannot talk to this one.

The official Mumble client can stay installed: the two share nothing. If you
had an earlier test build, install this one over it. Your groups carry over,
and the sound setup runs once more.

## Install on Linux

For 64-bit desktop Linux from about 2022 on: Ubuntu or Mint based on 22.04 or
later, Debian 12 or later, current Fedora, openSUSE Tumbleweed and Arch. Get
one package and `SHA256SUMS` from the
[Releases page](https://github.com/ascannertoddly/Mumopolis/releases), check it with
`sha256sum --ignore-missing -c SHA256SUMS`, then:

| Your system | Command |
|---|---|
| Ubuntu, Debian, Mint | `sudo apt install ./mumopolis_<version>-1_amd64.deb` |
| Fedora | `sudo dnf install ./mumopolis-<version>-1.x86_64.rpm` |
| openSUSE | `sudo zypper install --allow-unsigned-rpm ./mumopolis-<version>-1.x86_64.rpm` |
| Arch, Manjaro | `sudo pacman -U mumopolis-<version>-1-x86_64.pkg.tar.zst` |
| Any of these | `chmod +x Mumopolis-<version>-x86_64.AppImage`, then run it |

The AppImage installs nothing: paste invite links into the app, as clicking one
does not open it. If you have a firewall on, it must let Mumopolis accept UDP,
or friends connect the slower way. On Wayland, push to talk may only work while
the window is in front. Voice activation is not affected.

## First PC (the host)

1. Enter your name, choose **Start a new group on this PC** and name it.
2. Read the text under the group name. It says whether your router opened a
   port. You do not have to forward one by hand.
3. Choose **Invite a friend** and send the copied link to one friend.

## Friend's PC

1. Enter your name, choose **Join a friend's group** and paste the link.
2. Read the six digits to the host. The host compares them and chooses
   **Let in**.

If your router did not open a port, joining can take up to a minute while the
two PCs find a way through both routers. Keep both apps open.

Then talk, and type in the Mumopolis panel.

**Disconnect** leaves voice and **Connect** comes back. On the host's PC the
group keeps running for everyone else, also while the host looks at another
group, for as long as Mumopolis is open. Closing Mumopolis stops it.

## If your friend cannot get in

On the host, choose **Turn on Cloudflare tunnel**. The first time, it offers to
install Cloudflare's tunnel program for you (on Linux, install `cloudflared`
yourself; the app links to the instructions). When the panel says the tunnel is
on, send your friend a **new** invite.

## What to test

- Join with no port forwarded in either router.
- Join with the tunnel on.
- With a friend connected, have the host choose **Disconnect**, then
  **Connect**, then switch to another group and back. The friend should stay in
  throughout.
- After you have joined, restart the host's router or turn the tunnel off and
  on. Your friend should get back in without a new invite. This can take a few
  minutes.

## If something fails

If joining fails, the group stays in the list with the reason and keeps trying.
**Check again** tries at once. **Remove group** deletes it from this PC, so you
can paste a new invite. A router that still cannot be punched through needs the
tunnel or a forwarded UDP port; the panel names the port and address.

Note what the panel says, what you clicked and roughly when. Do not send invite
links, the files in `%APPDATA%\Mumopolis\Mumopolis`, or on Linux those in
`~/.local/share/Mumopolis`: they hold keys.

## Removing it

Uninstall from Windows settings, or remove the `mumopolis` package (or delete
the AppImage). Your keys and groups stay in the folder above; delete it if you
want them gone.
