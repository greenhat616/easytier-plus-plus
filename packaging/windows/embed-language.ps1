<#
.SYNOPSIS
Makes one MSI that shows its text in the user's language (topic#142).

.DESCRIPTION
`cargo xtask dist` builds Product.wxs twice, as -culture en-US (the base)
and as each other culture, then runs this script once per other culture.
It:

1. gives the localized database the base's ProductCode, so the transform
   changes text only, never which product is installed;
2. generates the transform from the base to the localized database, with no
   validation conditions (it applies to this base whatever the user's
   language);
3. stores it in the output MSI's _Storages under the decimal language ID,
   and adds that ID to the summary Template's language list.

Windows Installer applies an embedded transform named after the user's UI
language on its own when the Template lists that language; this is long
established but not documented by Microsoft. `TRANSFORMS=:2052` applies it
explicitly. Uses only the WindowsInstaller.Installer COM object that ships
with Windows.
#>
param(
    [Parameter(Mandatory)] [string] $Base,
    [Parameter(Mandatory)] [string] $Localized,
    [Parameter(Mandatory)] [int] $Language,
    [Parameter(Mandatory)] [string] $Out
)
$ErrorActionPreference = 'Stop'

$installer = New-Object -ComObject WindowsInstaller.Installer
function Invoke-Com($target, [string] $name, [string] $kind, [object[]] $arguments) {
    # COM objects reach here wrapped in PSObject, which IDispatch refuses.
    if ($arguments) {
        for ($i = 0; $i -lt $arguments.Count; $i++) {
            if ($arguments[$i] -is [psobject]) { $arguments[$i] = $arguments[$i].psobject.BaseObject }
        }
    }
    $target.GetType().InvokeMember($name, $kind, $null, $target, $arguments)
}
function Open-Database([string] $path, [int] $mode) {
    Invoke-Com $installer 'OpenDatabase' 'InvokeMethod' @($path, $mode)
}
function Invoke-Sql($database, [string] $sql, $record) {
    $view = Invoke-Com $database 'OpenView' 'InvokeMethod' @($sql)
    Invoke-Com $view 'Execute' 'InvokeMethod' @($record) | Out-Null
    $value = $null
    if ($sql.StartsWith('SELECT')) {
        $row = Invoke-Com $view 'Fetch' 'InvokeMethod' $null
        if ($row) { $value = Invoke-Com $row 'StringData' 'GetProperty' @([int] 1) }
    }
    Invoke-Com $view 'Close' 'InvokeMethod' $null | Out-Null
    $value
}
function New-Record([object[]] $strings) {
    $record = Invoke-Com $installer 'CreateRecord' 'InvokeMethod' @([int] $strings.Count)
    for ($i = 0; $i -lt $strings.Count; $i++) {
        Invoke-Com $record 'StringData' 'SetProperty' @([int] ($i + 1), [string] $strings[$i]) | Out-Null
    }
    $record
}
$read = 0      # msiOpenDatabaseModeReadOnly
$transact = 1  # msiOpenDatabaseModeTransact

$Base = (Resolve-Path $Base).Path
$Localized = (Resolve-Path $Localized).Path
$Out = [IO.Path]::GetFullPath($Out)
$folder = [IO.Path]::GetDirectoryName($Out)
$work = Join-Path $folder "$Language.msi"
$transform = Join-Path $folder "$Language.mst"
# Compared against a copy: $Out may be $Base, and COM releases the
# read-only handle only when it is collected.
$reference = Join-Path $folder "$Language-base.msi"
Copy-Item -LiteralPath $Base -Destination $reference -Force
if ($Out -ne $Base) { Copy-Item -LiteralPath $Base -Destination $Out -Force }
Copy-Item -LiteralPath $Localized -Destination $work -Force
Remove-Item -LiteralPath $transform -ErrorAction SilentlyContinue

$baseDb = Open-Database $reference $read
$code = Invoke-Sql $baseDb "SELECT ``Value`` FROM ``Property`` WHERE ``Property``='ProductCode'"
if ($code -notmatch '^\{[0-9A-F-]{36}\}$') { throw "the base package has no ProductCode ($code)" }
$workDb = Open-Database $work $transact
$language = Invoke-Sql $workDb "SELECT ``Value`` FROM ``Property`` WHERE ``Property``='ProductLanguage'"
if ($language -ne "$Language") { throw "$Localized is language $language, not $Language" }
Invoke-Sql $workDb "UPDATE ``Property`` SET ``Value``=? WHERE ``Property``='ProductCode'" (New-Record @($code)) | Out-Null
Invoke-Com $workDb 'Commit' 'InvokeMethod' $null | Out-Null

# The transform may change text only. A culture build that differs in
# anything else (as the Upgrade rows' language once did, msg#5469) would
# make the installer behave differently in Chinese: refuse it.
function Get-Rows($database, [string] $table, [int[]] $columns) {
    $view = Invoke-Com $database 'OpenView' 'InvokeMethod' @("SELECT * FROM ``$table``")
    Invoke-Com $view 'Execute' 'InvokeMethod' $null | Out-Null
    $rows = @()
    while ($row = Invoke-Com $view 'Fetch' 'InvokeMethod' $null) {
        $count = [int] (Invoke-Com $row 'FieldCount' 'GetProperty' $null)
        $fields = for ($k = 1; $k -le $count; $k++) {
            if ($columns -and $columns -notcontains $k) { continue }
            # A stream column cannot be read as a string; its row still counts.
            try { Invoke-Com $row 'StringData' 'GetProperty' @([int] $k) } catch { '<stream>' }
        }
        $rows += ($fields -join "`t")
    }
    Invoke-Com $view 'Close' 'InvokeMethod' $null | Out-Null
    ($rows | Sort-Object) -join "`n"
}
# Dialog text, fonts and messages.
$textTables = 'ActionText', 'Control', 'Dialog', 'Error', 'RadioButton', 'TextStyle', 'UIText'
# Tables whose rows stay but whose text column may differ: the columns
# compared, and the rows exempt.
$keyed = @{
    'LaunchCondition' = @{ Columns = @(1); Exempt = @() }                       # Condition, not Description
    'Property'        = @{ Columns = @(1, 2); Exempt = @('ProductLanguage') }
    'CustomAction'    = @{ Columns = @(1, 2, 3, 4); Exempt = @('SetLaunchCheckboxText') }
}
$tables = Get-Rows $baseDb '_Tables' @(1)
$changed = @()
foreach ($table in $tables -split "`n") {
    if ($textTables -contains $table) { continue }
    $columns = if ($keyed[$table]) { $keyed[$table].Columns } else { @() }
    $exempt = if ($keyed[$table]) { $keyed[$table].Exempt } else { @() }
    $keep = { param($rows) (@($rows -split "`n" | Where-Object { $_ -and $exempt -notcontains ($_ -split "`t")[0] })) -join "`n" }
    if ((& $keep (Get-Rows $baseDb $table $columns)) -ne (& $keep (Get-Rows $workDb $table $columns))) { $changed += $table }
}
if ((Get-Rows $workDb '_Tables' @(1)) -ne $tables) { $changed += '_Tables' }
if ($changed) { throw "the $Language build differs from the base beyond its text: $($changed -join ', ')" }

if (-not (Invoke-Com $workDb 'GenerateTransform' 'InvokeMethod' @($baseDb, $transform))) {
    throw "$Localized does not differ from $Base"
}
# Suppress only the code page change (msiTransformErrorChangeCodePage): the
# localized database has its language's code page. No validation: the
# transform applies to this base whatever the user's language.
Invoke-Com $workDb 'CreateTransformSummaryInfo' 'InvokeMethod' @($baseDb, $transform, [int] 0x20, [int] 0) | Out-Null
$workDb = $null
$baseDb = $null
[GC]::Collect(); [GC]::WaitForPendingFinalizers()

$outDb = Open-Database $Out $transact
$record = New-Record @("$Language", '')
Invoke-Com $record 'SetStream' 'InvokeMethod' @([int] 2, $transform) | Out-Null
$view = Invoke-Com $outDb 'OpenView' 'InvokeMethod' @('SELECT `Name`, `Data` FROM `_Storages`')
Invoke-Com $view 'Execute' 'InvokeMethod' $null | Out-Null
Invoke-Com $view 'Modify' 'InvokeMethod' @([int] 3, $record) | Out-Null  # msiViewModifyAssign
Invoke-Com $view 'Close' 'InvokeMethod' $null | Out-Null
$summary = Invoke-Com $outDb 'SummaryInformation' 'GetProperty' @([int] 1)
$template = Invoke-Com $summary 'Property' 'GetProperty' @([int] 7)
$platform, $languages = $template -split ';', 2
$list = @($languages -split ',' | Where-Object { $_ })
if ($list -notcontains "$Language") { $list += "$Language" }
Invoke-Com $summary 'Property' 'SetProperty' @([int] 7, "$platform;$($list -join ',')") | Out-Null
Invoke-Com $summary 'Persist' 'InvokeMethod' $null | Out-Null
Invoke-Com $outDb 'Commit' 'InvokeMethod' $null | Out-Null
$outDb = $null
[GC]::Collect(); [GC]::WaitForPendingFinalizers()
Remove-Item -LiteralPath $work, $transform, $reference
Write-Output "embedded the $Language transform in $Out (Template $platform;$($list -join ','))"
