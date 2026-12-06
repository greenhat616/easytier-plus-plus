<#
Drives an msiexec wizard through UI Automation on a disposable runner
(wizard.py, topic#142). Windows PowerShell 5.1, which has the UI Automation
client assemblies.

Starts `msiexec <Action> <Target> /l*v <Log> <Properties...>` with its full
UI, then for each name in -Steps waits for a button whose name starts with
it, saves a screenshot of the page as <Shots>\<Prefix>-<n>-<step>.png,
prints the page's visible text and check boxes, and clicks the button.
Prints `exit <code>` when msiexec has exited.
#>
param(
    [Parameter(Mandatory)] [string] $Action,
    [Parameter(Mandatory)] [string] $Target,
    [Parameter(Mandatory)] [string] $Log,
    [Parameter(Mandatory)] [string] $Shots,
    [Parameter(Mandatory)] [string] $Prefix,
    # Comma-separated: -File passes each parameter as one string.
    [Parameter(Mandatory)] [string] $Steps,
    [string] $Properties = ''
)
$ErrorActionPreference = 'Stop'
# The pages' text may be Chinese; wizard.py reads UTF-8.
[Console]::OutputEncoding = [Text.Encoding]::UTF8
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Drawing, System.Windows.Forms
$tree = [Windows.Automation.TreeScope]
$auto = [Windows.Automation.AutomationElement]
New-Item -ItemType Directory -Force $Shots | Out-Null

$arguments = @($Action, "`"$Target`"", '/l*v', "`"$Log`"") + @($Properties -split ',' | Where-Object { $_ })
# msiexec is a GUI program; its wizard window is what this test drives.
$msiexec = Start-Process msiexec.exe -ArgumentList $arguments -PassThru
$null = $msiexec.Handle  # keeps ExitCode readable after exit

function Get-Windows {
    $condition = New-Object Windows.Automation.PropertyCondition($auto::ProcessIdProperty, $msiexec.Id)
    @($auto::RootElement.FindAll($tree::Children, $condition))
}
function Get-Controls($window, $type) {
    $condition = New-Object Windows.Automation.PropertyCondition($auto::ControlTypeProperty, $type)
    @($window.FindAll($tree::Descendants, $condition) | Where-Object { -not $_.Current.IsOffscreen })
}
function Find-Button([string] $step) {
    foreach ($window in Get-Windows) {
        foreach ($button in Get-Controls $window ([Windows.Automation.ControlType]::Button)) {
            if ($button.Current.Name.Replace('&', '').StartsWith($step) -and $button.Current.IsEnabled) {
                return @($window, $button)
            }
        }
    }
    $null
}
function Save-Shot($window, [string] $name) {
    try {
        $rect = $window.Current.BoundingRectangle
        $bitmap = New-Object Drawing.Bitmap([int] $rect.Width, [int] $rect.Height)
        $graphics = [Drawing.Graphics]::FromImage($bitmap)
        $graphics.CopyFromScreen([int] $rect.X, [int] $rect.Y, 0, 0, $bitmap.Size)
        $bitmap.Save((Join-Path $Shots "$name.png"), [Drawing.Imaging.ImageFormat]::Png)
        $graphics.Dispose(); $bitmap.Dispose()
    } catch {
        Write-Output "screenshot $name failed: $($_.Exception.Message)"
    }
}

$index = 0
foreach ($step in $Steps -split ',') {
    $index++
    $deadline = (Get-Date).AddSeconds(600)
    $found = $null
    while (-not ($found = Find-Button $step)) {
        if ($msiexec.HasExited) { throw "msiexec exited ($($msiexec.ExitCode)) before step $step" }
        if ((Get-Date) -gt $deadline) {
            $names = foreach ($w in Get-Windows) { (Get-Controls $w ([Windows.Automation.ControlType]::Button)).Current.Name }
            throw "no enabled button '$step' (buttons: $($names -join ', '))"
        }
        Start-Sleep -Milliseconds 300
    }
    $window, $button = $found
    try { $window.SetFocus() } catch { }
    Start-Sleep -Milliseconds 500
    $name = '{0}-{1}-{2}' -f $Prefix, $index, ($step -replace '[^\w]', '')
    Save-Shot $window $name
    $texts = foreach ($text in Get-Controls $window ([Windows.Automation.ControlType]::Text)) { $text.Current.Name }
    $boxes = foreach ($box in Get-Controls $window ([Windows.Automation.ControlType]::CheckBox)) { $box.Current.Name }
    Write-Output "page $name [$($window.Current.Name)]: $(($texts | Where-Object { $_ }) -join ' / ')"
    Write-Output "checkboxes $name`: $(@($boxes).Count) $($boxes -join ', ')"
    $button.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
    Start-Sleep -Seconds 1  # the next page replaces this one
    # Windows PowerShell reads this file as ANSI: the Chinese Install,
    # Repair and Remove are written as escapes.
    if ($step -match '^(Install|Repair|Remove|安装|修复|删除)') {
        Start-Sleep -Seconds 2
        foreach ($w in Get-Windows) { Save-Shot $w "$Prefix-$index-progress" }
    }
}
if (-not $msiexec.WaitForExit(600000)) { throw 'msiexec did not exit after the last step' }
Write-Output "exit $($msiexec.ExitCode)"
