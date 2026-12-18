<#
Writes a test transform that restarts the CLI service just after version
verification (package.py), or points INSTALLFOLDER at -Folder through the
Property table, the way an administrator's transform would (wizard.py,
topic#142). Windows PowerShell or pwsh; WindowsInstaller COM only.
#>
param(
    [Parameter(Mandatory)] [string] $Msi,
    [Parameter(Mandatory, ParameterSetName='Folder')] [string] $Folder,
    [Parameter(Mandatory, ParameterSetName='Restart')] [switch] $Restart,
    [Parameter(Mandatory)] [string] $Out
)
$ErrorActionPreference = 'Stop'
$installer = New-Object -ComObject WindowsInstaller.Installer
function Invoke-Com($target, [string] $name, [string] $kind, [object[]] $arguments) {
    if ($arguments) {
        for ($i = 0; $i -lt $arguments.Count; $i++) {
            if ($arguments[$i] -is [psobject]) { $arguments[$i] = $arguments[$i].psobject.BaseObject }
        }
    }
    $target.GetType().InvokeMember($name, $kind, $null, $target, $arguments)
}
$changed = [IO.Path]::ChangeExtension($Out, '.msi')
Copy-Item -LiteralPath $Msi -Destination $changed -Force
$base = Invoke-Com $installer 'OpenDatabase' 'InvokeMethod' @($Msi, [int] 0)
$database = Invoke-Com $installer 'OpenDatabase' 'InvokeMethod' @($changed, [int] 1)
if ($Restart) {
    # Modify the type 51 setter in the test copy only. Run the original
    # deferred action intact, with a different SCM process at its entry.
    $sql = "SELECT ``Action``, ``Target`` FROM ``CustomAction`` WHERE ``Source`` = 'PrepareService'"
    $view = Invoke-Com $database 'OpenView' 'InvokeMethod' @($sql)
    Invoke-Com $view 'Execute' 'InvokeMethod' $null | Out-Null
    $row = Invoke-Com $view 'Fetch' 'InvokeMethod' $null
    $target = Invoke-Com $row 'StringData' 'GetProperty' @([int] 2)
    if ($target -notmatch '^(.* -EncodedCommand )([A-Za-z0-9+/=]+)$') { throw 'Unknown command' }
    $encoding = [Text.Encoding]::Unicode
    $body = $encoding.GetString([Convert]::FromBase64String($Matches[2]))
    $body = 'Restart-Service -Name edpp-host -ErrorAction Stop; ' + $body
    $target = $Matches[1] + [Convert]::ToBase64String($encoding.GetBytes($body))
    Invoke-Com $row 'StringData' 'SetProperty' @([int] 2, $target) | Out-Null
    Invoke-Com $view 'Modify' 'InvokeMethod' @([int] 2, $row) | Out-Null
} else {
    $record = Invoke-Com $installer 'CreateRecord' 'InvokeMethod' @([int] 1)
    Invoke-Com $record 'StringData' 'SetProperty' @([int] 1, $Folder) | Out-Null
    $view = Invoke-Com $database 'OpenView' 'InvokeMethod' @("INSERT INTO ``Property`` (``Property``, ``Value``) VALUES ('INSTALLFOLDER', ?)")
    Invoke-Com $view 'Execute' 'InvokeMethod' @($record) | Out-Null
}
Invoke-Com $view 'Close' 'InvokeMethod' $null | Out-Null
Invoke-Com $database 'Commit' 'InvokeMethod' $null | Out-Null
Invoke-Com $database 'GenerateTransform' 'InvokeMethod' @($base, $Out) | Out-Null
Invoke-Com $database 'CreateTransformSummaryInfo' 'InvokeMethod' @($base, $Out, [int] 0, [int] 0) | Out-Null
Write-Output "wrote $Out"
