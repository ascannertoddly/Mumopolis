# Stage the built programs and notices, then make the installer.
# Usage: installer/build.ps1 -Version 0.1.0
param([Parameter(Mandatory)][string]$Version)
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$stage = Join-Path $root "build/stage"
$out = Join-Path $root "build/installer"

Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $stage, $out, "$stage/plugins", "$stage/licenses" | Out-Null

# INS-8: our own program name, so that it is not taken for an installed Mumble's.
Copy-Item "$root/build/mumble/mumble.exe" "$stage/mumopolis.exe"
Copy-Item "$root/build/mumble/mumble-server.exe" $stage
Copy-Item "$root/agent/target/release/mumo-agent.exe" $stage
Copy-Item "$root/build/mumble/*.dll" $stage -ErrorAction SilentlyContinue
Copy-Item "$root/build/mumble/plugins/*.dll" "$stage/plugins" -ErrorAction SilentlyContinue
Copy-Item "$root/THIRD_PARTY_NOTICES.md", "$root/LICENSE" "$stage/licenses"
Copy-Item "$root/mumble/LICENSE" "$stage/licenses/Mumble-LICENSE.txt"
Copy-Item "$root/mumble/3rdPartyLicenses/*" "$stage/licenses" -Recurse

# INS-7: what is inside, with versions and licenses. cargo-deny has already
# failed the build on a license that is not allowed.
$meta = cargo metadata --manifest-path "$root/agent/Cargo.toml" --format-version 1 --locked `
  --filter-platform x86_64-pc-windows-msvc | ConvertFrom-Json
if ($LASTEXITCODE -ne 0) { throw "could not list the Rust dependencies" }
$list = @("Rust packages (name version: license)") + ($meta.packages |
  Sort-Object name, version | ForEach-Object { "$($_.name) $($_.version): $($_.license)" })
if ($env:MUMBLE_ENVIRONMENT_DIR) {
  $list += @("", "C and C++ libraries built into Mumble (vcpkg)")
  $list += & "$env:MUMBLE_ENVIRONMENT_DIR/vcpkg.exe" list
  if ($LASTEXITCODE -ne 0) { throw "could not list the C++ dependencies" }
}
$list | Set-Content "$stage/licenses/dependencies.txt"

# WiX 5 is pinned: later versions add a fee for some users.
dotnet tool install --global wix --version 5.0.2
if ($LASTEXITCODE -ne 0) { throw "could not install WiX" }
wix extension add --global WixToolset.Firewall.wixext/5.0.2
if ($LASTEXITCODE -ne 0) { throw "could not add the firewall extension" }
wix extension add --global WixToolset.UI.wixext/5.0.2
if ($LASTEXITCODE -ne 0) { throw "could not add the dialog extension" }

$msi = "$out/Mumopolis-$Version-x64.msi"
wix build "$PSScriptRoot/mumopolis.wxs" -arch x64 -ext WixToolset.Firewall.wixext `
  -ext WixToolset.UI.wixext `
  -d "Version=$Version" -d "Stage=$stage" `
  -d "Icon=$root/mumble/icons/mumopolis.ico" -o $msi
if ($LASTEXITCODE -ne 0) { throw "the installer did not build" }

# INS-5: the download page shows this.
(Get-FileHash $msi -Algorithm SHA256).Hash.ToLower() + "  " + (Split-Path -Leaf $msi) |
  Set-Content "$msi.sha256"
