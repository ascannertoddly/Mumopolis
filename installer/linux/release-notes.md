An early **test build** of Mumopolis for 64-bit desktop Linux. Expect bugs. The
packages are not signed.

It runs where glibc is 2.35 or later: Ubuntu or Mint based on 22.04 or later,
Debian 12 or later, current Fedora, openSUSE Tumbleweed and Arch.

Download one package and `SHA256SUMS`, check it, then install it:

```sh
sha256sum --ignore-missing -c SHA256SUMS
```

| Your system | Command |
|---|---|
| Ubuntu, Debian, Mint | `sudo apt install ./mumopolis_*_amd64.deb` |
| Fedora | `sudo dnf install ./mumopolis-*.x86_64.rpm` |
| openSUSE | `sudo zypper install --allow-unsigned-rpm ./mumopolis-*.x86_64.rpm` |
| Arch, Manjaro | `sudo pacman -U mumopolis-*-x86_64.pkg.tar.zst` |
| Any of these | `chmod +x Mumopolis-*-x86_64.AppImage`, then run it |

Good to know:

- On Linux your keys are protected only by file permissions. They are not
  encrypted.
- With the AppImage, paste invite links into the app. Clicking one does not
  open it.
- The install and start checks ran without sound hardware. Please report
  problems with your microphone or speakers.

How to try it with a friend:
[docs/try-it.md](https://github.com/ascannertoddly/Mumopolis/blob/main/docs/try-it.md).
Report security problems privately, as
[SECURITY.md](https://github.com/ascannertoddly/Mumopolis/blob/main/SECURITY.md)
describes.
