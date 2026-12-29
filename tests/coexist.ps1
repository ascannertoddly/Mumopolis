# INS-9: on a PC with the official Mumble client running, the installed
# Mumopolis opens, moves its own earlier data out of Mumble's folders and
# changes nothing of Mumble's. For a CI machine: it writes to the user's folders
# and registry.
# Usage: tests/coexist.ps1 -Mumble <official mumble.exe> -Ours <mumopolis.exe>
param([Parameter(Mandatory)][string]$Mumble, [Parameter(Mandatory)][string]$Ours)
$ErrorActionPreference = "Stop"

$theirFolders = "$env:APPDATA\Mumble", "$env:LOCALAPPDATA\Mumble"
$earlier = "$env:APPDATA\Mumble\Mumble\mumopolis"
$earlierKey = "HKCU:\Software\Mumble\Mumble\mumopolis"
$data = "$env:APPDATA\Mumopolis\Mumopolis\agent"
$settings = "$env:LOCALAPPDATA\Mumopolis\Mumopolis\mumble_settings.json"

# What a version up to 0.1.44 left behind.
New-Item -ItemType Directory -Force $earlier | Out-Null
Set-Content "$earlier\ci-earlier.txt" "kept"
New-Item -Force $earlierKey | Out-Null
Set-ItemProperty $earlierKey -Name name -Value "ci-earlier"

# Everything of Mumble's: files with their contents, and its registry key.
function Snapshot {
  $files = $theirFolders | Where-Object { Test-Path $_ } |
    ForEach-Object { Get-ChildItem $_ -Recurse -File -Force } |
    Where-Object { -not $_.FullName.StartsWith($earlier) } |
    ForEach-Object {
      # Mumble may have a file open, and keeps mumble.lock to itself: of that
      # one only its presence and time can be compared.
      $file = $_
      try {
        $stream = [IO.File]::Open($file.FullName, "Open", "Read", "ReadWrite, Delete")
        try { "$($file.FullName) $((Get-FileHash -InputStream $stream).Hash)" } finally { $stream.Close() }
      } catch [IO.IOException] {
        "$($file.FullName) locked $($file.LastWriteTimeUtc.Ticks)"
      }
    }
  $keys = Get-ChildItem "HKCU:\Software\Mumble" -Recurse -ErrorAction SilentlyContinue |
    Where-Object { -not $_.Name.EndsWith("\mumopolis") } |
    ForEach-Object { $k = $_; $k.Name; $k.GetValueNames() | ForEach-Object { "$($k.Name) $_=$($k.GetValue($_))" } }
  @($files) + @($keys) | Sort-Object
}

$official = Start-Process $Mumble -PassThru
try {
  Start-Sleep 30
  if ($official.HasExited) { throw "the official Mumble did not stay open: $($official.ExitCode)" }
  $before = Snapshot
  if (-not $before) { throw "the official Mumble wrote nothing, so there is nothing to compare" }

  # Without -m: with Mumble's single-instance channel, Mumopolis would hand over
  # to the running Mumble and leave without doing anything.
  $env:MUMOPOLIS_CHECK_DIALOGS = "1"
  $run = Start-Process $Ours -PassThru
  if (-not $run.WaitForExit(120000)) { $run.Kill(); throw "Mumopolis hung beside Mumble" }
  Remove-Item Env:MUMOPOLIS_CHECK_DIALOGS
  if ($run.ExitCode -ne 0) { throw "Mumopolis failed beside Mumble: $($run.ExitCode)" }

  if (-not (Test-Path $settings)) { throw "Mumopolis did not open: no settings of its own" }
  if (-not (Test-Path "$data\ci-earlier.txt")) { throw "earlier keys and groups were not moved" }
  if (Test-Path $earlier) { throw "earlier folder left in Mumble's" }
  $moved = (Get-ItemProperty "HKCU:\Software\Mumopolis\Mumopolis\mumopolis").name
  if ($moved -ne "ci-earlier") { throw "earlier options were not moved" }
  if (Test-Path $earlierKey) { throw "earlier options left in Mumble's key" }

  if ($official.HasExited) { throw "the official Mumble closed" }
  $changed = Compare-Object $before (Snapshot)
  if ($changed) { $changed | Format-Table -Wrap | Out-String | Write-Host; throw "Mumble's files changed" }
} finally {
  if (-not $official.HasExited) { $official.Kill() }
}

# Leave the machine as a first install finds it.
Remove-Item -Recurse -Force $data, "HKCU:\Software\Mumopolis"
"Mumopolis and Mumble ran side by side and shared nothing."
