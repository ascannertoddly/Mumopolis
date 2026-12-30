# INS-2: opening the installer asks before it installs anything. Cancel leaves
# the PC as it was; Proceed installs. Needs an administrator and a desktop.
param([Parameter(Mandatory)][string]$Msi)
$ErrorActionPreference = "Stop"
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
$dir = "$env:ProgramFiles\Mumopolis"

$named = {
  param($from, $scope, $name)
  $from.FindFirst($scope, [System.Windows.Automation.PropertyCondition]::new(
    [System.Windows.Automation.AutomationElement]::NameProperty, $name))
}
# The installer's button with this name, once one of its windows shows it.
function Wait-Button($name) {
  foreach ($i in 1..120) {
    $all = [System.Windows.Automation.AutomationElement]::RootElement.FindAll("Children",
      [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::NameProperty, "Mumopolis Setup"))
    foreach ($window in $all) {
      $button = & $named $window "Descendants" $name
      if ($button -and $button.Current.IsEnabled) { return @($window, $button) }
    }
    Start-Sleep 1
  }
  throw "the installer did not offer $name"
}
function Press($button) {
  $button.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
}

# Cancel: nothing is installed.
$p = Start-Process msiexec -ArgumentList "/i `"$Msi`"" -PassThru
$window, $proceed = Wait-Button "Proceed"
$texts = $window.FindAll("Descendants", [System.Windows.Automation.Condition]::TrueCondition) |
  ForEach-Object { $_.Current.Name }
if (-not ($texts -match "^Proceed to install Mumopolis version \d+\.\d+\.\d+\?$")) {
  throw "the question is missing: $($texts -join ' | ')"
}
$null, $cancel = Wait-Button "Cancel"
Press $cancel
$null, $finish = Wait-Button "Finish"
Press $finish
if (-not $p.WaitForExit(60000)) { $p.Kill(); throw "the cancelled installer did not close" }
if (Test-Path "$dir\mumopolis.exe") { throw "Cancel still installed it" }

# Proceed: it installs.
$p = Start-Process msiexec -ArgumentList "/i `"$Msi`"" -PassThru
$null, $proceed = Wait-Button "Proceed"
Press $proceed
$null, $finish = Wait-Button "Finish"
Press $finish
if (-not $p.WaitForExit(120000)) { $p.Kill(); throw "the installer did not close" }
if (-not (Test-Path "$dir\mumopolis.exe")) { throw "Proceed did not install it" }

# Leave the PC clean for the next check.
$p = Start-Process msiexec -ArgumentList "/x `"$Msi`" /qn" -Wait -PassThru
if ($p.ExitCode -ne 0) { throw "could not remove it again: $($p.ExitCode)" }
