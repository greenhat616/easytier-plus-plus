<#
Writes a transform that points INSTALLFOLDER at -Folder through the
Property table, the way an administrator's transform would (wizard.py,
topic#142). Windows PowerShell or pwsh; WindowsInstaller COM only.
#>
param(
    [Parameter(Mandatory)] [string] $Msi,
    [Parameter(Mandatory)] [string] $Folder,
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
$record = Invoke-Com $installer 'CreateRecord' 'InvokeMethod' @([int] 1)
Invoke-Com $record 'StringData' 'SetProperty' @([int] 1, $Folder) | Out-Null
$view = Invoke-Com $database 'OpenView' 'InvokeMethod' @("INSERT INTO ``Property`` (``Property``, ``Value``) VALUES ('INSTALLFOLDER', ?)")
Invoke-Com $view 'Execute' 'InvokeMethod' @($record) | Out-Null
Invoke-Com $view 'Close' 'InvokeMethod' $null | Out-Null
Invoke-Com $database 'Commit' 'InvokeMethod' $null | Out-Null
Invoke-Com $database 'GenerateTransform' 'InvokeMethod' @($base, $Out) | Out-Null
Invoke-Com $database 'CreateTransformSummaryInfo' 'InvokeMethod' @($base, $Out, [int] 0, [int] 0) | Out-Null
Write-Output "wrote $Out (INSTALLFOLDER=$Folder)"
