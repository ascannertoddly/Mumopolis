# Trying the M1 test build

This is an early build for trying out. It has one fixed host, temporary chat
and no history yet (docs/PLAN.md).

## Install (both PCs)

1. Get `Mumopolis-<version>-x64.msi` and its `.sha256` file from the Windows
   build of the branch or release you are testing.
2. Optional check, in PowerShell: `Get-FileHash .\Mumopolis-<version>-x64.msi`
   and compare it with the `.sha256` file.
3. Run it. The installer is not signed yet, so Windows says it protected your
   PC. Choose **More info**, then **Run anyway**. Leave SmartScreen and your
   antivirus on.
4. Start **Mumopolis** from the Start menu and go through the sound setup.

## First PC (the host)

1. Enter your name, choose **Start a new group on this PC** and name it.
2. Read the line under the group name. It says whether your router opened a
   port. If it did not, friends outside your home may not be able to join.
3. Choose **Invite a friend** and send the copied link to one friend.

## Friend's PC

1. Enter your name, choose **Join a friend's group** and paste the link.
2. Read the six digits to the host. The host compares them and chooses
   **Let in**.

Then talk, and type in the Mumopolis panel.

## If something fails

Note what the panel says, what you clicked and roughly when. Do not send invite
links or the files in `%APPDATA%\Mumble\Mumble\mumopolis`: they hold keys.

## Removing it

Uninstall from Windows settings. Your keys and groups stay in the folder above;
delete it if you want them gone.
