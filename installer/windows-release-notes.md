An early **test build** of Mumopolis for 64-bit Windows 10 and 11. Expect bugs.

Download the `.msi` file and run it. The installer is not signed yet, so Windows
says it protected your PC. Choose **More info**, then **Run anyway**. Leave
SmartScreen and your antivirus on. The installer then asks before it installs;
choose **Proceed**. The official Mumble client can stay
installed: the two share nothing.

Optional check, in PowerShell: run `Get-FileHash` on the `.msi` file and compare
the result with the SHA-256 below.

How to try it with a friend:
[docs/try-it.md](https://github.com/ascannertoddly/Mumopolis/blob/main/docs/try-it.md).
Report security problems privately, as
[SECURITY.md](https://github.com/ascannertoddly/Mumopolis/blob/main/SECURITY.md)
describes.
