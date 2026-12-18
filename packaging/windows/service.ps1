# Deferred, non-impersonating MSI actions. No script or command line is
# loaded from the old package, the caller, PATH or an SCM ImagePath.
param([string]$Action, [string]$Version)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$system = [Environment]::SystemDirectory
# Resolve the same 64-bit machine locations validated by validate_msi_paths.
function Get-MachineLocation($Key, $Value) {
    $entry = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey($Key)
    try {
        $raw = $entry.GetValue($Value, $null, [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
        $path = $raw -replace '%SystemDrive%', ([IO.Path]::GetPathRoot($system).TrimEnd('\'))
        if ($path -notmatch '^[a-z]:\\' -or $path.Contains('%')) { throw 'Invalid machine location' }
        return $path.TrimEnd('\')
    } finally { $entry.Dispose() }
}
$programs = Get-MachineLocation 'SOFTWARE\Microsoft\Windows\CurrentVersion' 'ProgramFilesDir'
$data = Get-MachineLocation 'SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList' 'ProgramData'
$payload = "$programs\Easytier++"
$exe = "$payload\edpp-host.exe"
$maintenance = "$data\EasytierPP.maintenance"
$packageKey = 'HKEY_LOCAL_MACHINE\SOFTWARE\EasytierPP\Package'
$admins = 'S-1-5-32-544','S-1-5-18'
$trusted = $admins + 'S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464'
$env:PSModulePath = "$system\WindowsPowerShell\v1.0\Modules"

function Assert-SafePath($Path, [switch]$Private) {
    $item = Get-Item -Force -LiteralPath $Path
    if (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -or $item.LinkType -eq 'HardLink') {
        throw "Refusing linked path: $Path"
    }
    $acl = $item.GetAccessControl()
    $owner = $acl.GetOwner([Security.Principal.SecurityIdentifier]).Value
    $descriptor = [Security.AccessControl.RawSecurityDescriptor]::new($acl.GetSecurityDescriptorBinaryForm(), 0)
    if (!$descriptor.DiscretionaryAcl) { throw "Missing ACL: $Path" }
    $restricted = $false
    foreach ($ace in $descriptor.DiscretionaryAcl) {
        if ($ace.AceFlags -band [Security.AccessControl.AceFlags]::InheritOnly) { continue }
        if ($ace.AceType -ne 'AccessAllowed') { throw "Unknown permission: $Path" }
        $sid = $ace.SecurityIdentifier.Value
        if ($trusted -contains $sid) { continue }
        if ($sid -eq 'S-1-3-4' -and $ace.AccessMask -eq 0x20000) { $restricted = $true; continue }
        $mask = if ($Private) { 0 } else { 0x1200a9 }
        if ($ace.AccessMask -band (-bnot $mask)) { throw "Unsafe permissions: $Path" }
    }
    if ($trusted -notcontains $owner -and ($item.PSIsContainer -or !$restricted)) {
        throw "Unsafe owner: $Path"
    }
}

function Assert-SafeTree($Path) {
    Assert-SafePath $Path
    foreach ($entry in Get-ChildItem -LiteralPath $Path -Force) {
        if ($entry.PSIsContainer) { Assert-SafeTree $entry.FullName }
        else { Assert-SafePath $entry.FullName }
    }
}

function Protect-Item($Path) {
    $item = Get-Item -Force -LiteralPath $Path
    $acl = $item.GetAccessControl()
    $flags = if ($item.PSIsContainer) { 'OICI' } else { '' }
    $acl.SetSecurityDescriptorSddlForm("O:SYD:P(A;$flags;FA;;;SY)(A;$flags;FA;;;BA)(A;$flags;FRFX;;;BU)(A;$flags;RC;;;OW)")
    $item.SetAccessControl($acl)
}

function Protect-Payload {
    Protect-Item $payload
    foreach ($name in 'edpp-host.exe','edpp-ctl.exe','edpp-ui.exe','package-managed-service','cores') {
        Protect-Item "$payload\$name"
    }
    foreach ($entry in Get-ChildItem -Force -Recurse -LiteralPath "$payload\cores") {
        Protect-Item $entry.FullName
    }
    if ((Get-Item -LiteralPath "$payload\package-managed-service").Length -ne 0) {
        throw 'Invalid package marker'
    }
    # This registry value is authored by WriteRegistryValues, never
    # interpolated into PowerShell. The host rechecks the SID at first boot.
    $user = [Microsoft.Win32.Registry]::GetValue($packageKey, 'InitialUser', '')
    if ($user) {
        if ($user -isnot [string] -or $user -cnotmatch '\AS-1-5-21(-[0-9]{1,10}){4}\z' -or
            [uint32]$user.Split('-')[-1] -lt 1000 -or
            ![Security.Principal.SecurityIdentifier]::new($user).IsAccountSid()) {
            throw 'ETD_ALLOW_USER must identify a single account'
        }
        [IO.File]::WriteAllText("$payload\allow-user", $user)
        Protect-Item "$payload\allow-user"
    }
}

function Invoke-Tool($File, $Arguments, $Timeout) {
    $info = [Diagnostics.ProcessStartInfo]::new($File, $Arguments)
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true # CREATE_NO_WINDOW
    $info.WorkingDirectory = $system
    $info.EnvironmentVariables.Clear()
    $windows = [IO.Path]::GetDirectoryName($system)
    $info.EnvironmentVariables['SystemRoot'] = $windows
    $info.EnvironmentVariables['windir'] = $windows
    $info.EnvironmentVariables['SystemDrive'] = [IO.Path]::GetPathRoot($windows).TrimEnd('\')
    $info.EnvironmentVariables['ComSpec'] = "$system\cmd.exe"
    $info.RedirectStandardOutput = $true
    $info.StandardOutputEncoding = [Text.Encoding]::UTF8
    $info.RedirectStandardError = $true
    $child = [Diagnostics.Process]::Start($info)
    try {
        $stdout = $child.StandardOutput.ReadToEndAsync()
        $stderr = $child.StandardError.ReadToEndAsync()
        if (!$child.WaitForExit($Timeout)) {
            $child.Kill()
            throw "Timed out: $File $Arguments"
        }
        if ($Arguments -eq '--host service --json --timeout 2 status') {
            if ($child.ExitCode -eq 3) { return } # IPC still unavailable
            if (!$child.ExitCode) { return ($stdout.Result | ConvertFrom-Json).host }
        }
        if ($child.ExitCode) { throw "$File $Arguments failed ($($child.ExitCode))" }
        if ($Arguments -eq '--version') { return $stdout.Result.Trim() }
    } finally { $child.Dispose() }
}

function Get-VersionRank([string]$Text) {
    if ($Text -cnotmatch '\A(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(?:-(beta|rc)\.([1-9][0-9]?))?\z') {
        throw 'Unrecognized service version'
    }
    $rank = 200
    if ($Matches[4] -eq 'beta') { $rank = [int]$Matches[5] }
    if ($Matches[4] -eq 'rc') { $rank = 100 + [int]$Matches[5] }
    return [version]::new([int]$Matches[1], [int]$Matches[2], [int]$Matches[3], $rank)
}

function Wait-PendingDeletion($Name) {
    # SCM can hide a marked service from enumeration while it still
    # reserves the name. Do not open a handle that would prolong deletion.
    $key = "HKEY_LOCAL_MACHINE\SYSTEM\CurrentControlSet\Services\$Name"
    $clock = [Diagnostics.Stopwatch]::StartNew()
    while ([Microsoft.Win32.Registry]::GetValue($key, 'DeleteFlag', 0)) {
        if ($clock.ElapsedMilliseconds -ge 60000) { throw "Service deletion timed out: $Name" }
        Start-Sleep -Milliseconds 200
    }
}

function Assert-PackageRank {
    $v = Get-VersionRank $Version
    $expected = 'v{0:000}{1:000}{2:00000}{3:000}' -f $v.Major,$v.Minor,$v.Build,$v.Revision
    if ([Microsoft.Win32.Registry]::GetValue($packageKey, 'Rank', '') -cne $expected) {
        throw 'Cannot verify the installed package version'
    }
}

function Get-Registration($Name) {
    $service = Get-CimInstance Win32_Service -Filter "Name='$Name'" -OperationTimeoutSec 5
    if (!$service -and (Test-Path -LiteralPath "HKLM:\SYSTEM\CurrentControlSet\Services\$Name")) {
        throw "Could not verify the service registration: $Name"
    }
    return $service
}

function Assert-Registration($Service, $File) {
    if ($Service.PathName -notin @("""$File"" run --mode service", "$File run --mode service") -or
        $Service.StartName -notin 'LocalSystem','NT AUTHORITY\SYSTEM' -or
        $Service.ServiceType -ne 'Own Process') {
        throw "Unexpected service registration: $($Service.Name)"
    }
}

function Stop-VerifiedService($Service, $File) {
    Assert-Registration $Service $File
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $process = $null
    try {
        if ($Service.ProcessId) {
            $process = [Diagnostics.Process]::GetProcessById($Service.ProcessId)
            if ($process.MainModule.FileName -ne $File) { throw 'Unexpected running service image' }
        }
        $remaining = 60000 - $clock.ElapsedMilliseconds
        if ($remaining -le 0) { throw "Service stop timed out: $($Service.Name)" }
        if ($Service.State -notin 'Stopped','Stop Pending') {
            Invoke-Tool "$system\sc.exe" "stop $($Service.Name)" $remaining
        }
        # Query SCM directly. Do not start a CIM operation with its own
        # timeout near the end of the common stop and process-exit budget.
        $controller = [System.ServiceProcess.ServiceController]::new($Service.Name)
        try {
            do {
                $controller.Refresh()
                $stopped = $controller.Status -eq 'Stopped' -and (!$process -or $process.HasExited)
                $remaining = 60000 - $clock.ElapsedMilliseconds
                if ($remaining -le 0) { throw "Service stop timed out: $($Service.Name)" }
                if (!$stopped) { Start-Sleep -Milliseconds ([Math]::Min(200L, $remaining)) }
            } until ($stopped)
        } finally { $controller.Dispose() }
    } finally { if ($process) { $process.Dispose() } }
}

function Get-PreviousInstall($Name, $Folder, $Binary) {
    $root = "$programs\$Folder"
    $file = "$root\$Binary.exe"
    $service = Get-Registration $Name
    if ($Name -eq 'edpp-host' -and $service -and $service.PathName -eq """$exe"" run --mode service") {
        Assert-Registration $service $exe
        Assert-PackageRank
        return
    }
    if (!$service -and !(Test-Path -LiteralPath $root) -and
        !(Test-Path -LiteralPath "$data\$Folder.maintenance\lifecycle.json") -and
        !(($Folder -eq 'EasyTierDesk') -and (Test-Path -LiteralPath "$data\$Folder"))) { return }
    if ($service) { Assert-Registration $service $file }
    Assert-SafeTree $root
    if (!(Test-Path -LiteralPath $file -PathType Leaf)) { throw "Repair missing service image: $file" }
    Assert-SafePath "$data\$Folder.maintenance" -Private
    Assert-SafePath "$data\$Folder.maintenance\lifecycle.json" -Private
    foreach ($part in '', '.session', '.results') {
        if (Test-Path -LiteralPath "$data\$Folder$part") { Assert-SafePath "$data\$Folder$part" -Private }
    }
    # CheckVersions has already authenticated each running SCM PID.
    if (!$service -or $service.State -eq 'Stopped') {
        $reported = Invoke-Tool $file '--version' 10000
        if (!$reported.StartsWith("$Binary ") -or
            (Get-VersionRank $reported.Substring($Binary.Length + 1)) -gt (Get-VersionRank $Version)) {
            throw "Unknown or newer service version: $Name"
        }
    }
    return @{ Name=$Name; Folder=$Folder; File=$file; Service=$service }
}

function Remove-PreviousInstall($Old) {
    $folder = $Old.Folder
    if ($Old.Service) { Stop-VerifiedService $Old.Service $Old.File }
    if ($folder -eq 'EasyTierDesk' -and ((Test-Path -LiteralPath "$data\$folder.session") -or
        (Test-Path -LiteralPath "$data\$folder.results"))) {
        Invoke-Tool $Old.File 'reclaim --mode elevated-session --all-users --purge' 120000
    }
    # The old command takes both locks. Its helper may outlive the parent.
    Invoke-Tool $Old.File 'uninstall' 300000
    $clock = [Diagnostics.Stopwatch]::StartNew()
    while ((Test-Path -LiteralPath "HKLM:\SYSTEM\CurrentControlSet\Services\$($Old.Name)") -or
           (Test-Path -LiteralPath "$programs\$folder") -or (Test-Path -LiteralPath "$data\$folder") -or
           (Test-Path -LiteralPath "$data\$folder.maintenance\lifecycle.json")) {
        if ($clock.ElapsedMilliseconds -ge 60000) { throw "Removal still pending: $folder" }
        Start-Sleep -Milliseconds 200
    }
    if (Get-Registration $Old.Name) { throw "Service still registered: $folder" }
}

function Assert-Quiescent {
    if (Test-Path -LiteralPath $maintenance) {
        Assert-SafePath $maintenance -Private
        foreach ($name in 'maintenance-command.lock','host.lock') {
            $path = "$maintenance\$name"
            if (Test-Path -LiteralPath $path) {
                Assert-SafePath $path -Private
                [IO.File]::Open($path, 'Open', 'ReadWrite', 'None').Dispose()
            }
        }
    }
}

if ($Action -eq 'WaitForDeletion') {
    Wait-PendingDeletion 'edpp-host'
    Wait-PendingDeletion 'easytier-desk-host'
    return
}
if ($Action -in 'RollbackAuto','RollbackManual') {
    $service = Get-Registration 'edpp-host'
    if ($service -and $service.StartMode -eq 'Disabled') {
        Assert-Registration $service $exe
        $mode = if ($Action -eq 'RollbackAuto') { 'auto' } else { 'demand' }
        Invoke-Tool "$system\sc.exe" "config edpp-host start= $mode" 10000
    }
    return
}

if (Test-Path -LiteralPath $payload) { Assert-SafeTree $payload }
switch ($Action) {
    'ProtectPayload' { Protect-Payload }
    'VerifyServing' {
        # SCM Running precedes self-check. The packaged CLI verifies its
        # peer and gets the build from Welcome, independently of MSI stamps.
        $service = Get-Registration 'edpp-host'
        Assert-Registration $service $exe
        $expected = Invoke-Tool $exe '--version' 10000
        $clock = [Diagnostics.Stopwatch]::StartNew()
        do {
            $reply = Invoke-Tool "$payload\edpp-ctl.exe" '--host service --json --timeout 2 status' 5000
            if ($reply.phase -eq 'serving') {
                if ($reply.mode -ne 'service' -or "edpp-host $($reply.build)" -cne $expected) {
                    throw 'Unexpected service build or mode'
                }
                return
            }
            Start-Sleep -Milliseconds 250
        } while ($clock.ElapsedMilliseconds -lt 60000)
        throw 'Service did not become ready'
    }
    'CleanupRuntime' {
        $service = Get-Registration 'edpp-host'
        if ($service) {
            Assert-Registration $service $exe
            if ($service.StartMode -ne 'Disabled') { throw 'Service restart is not inhibited' }
        }
        Invoke-Tool $exe 'cleanup-runtime' 300000
    }
    'CheckInstalledRank' { Assert-PackageRank }
    'StopPackage' {
        $service = Get-Registration 'edpp-host'
        if ($service) {
            Assert-Registration $service $exe
            # Keep SCM unable to restart this service even after cleanup
            # releases the runtime lock. MSI rollback restores the policy.
            Invoke-Tool "$system\sc.exe" 'config edpp-host start= disabled' 10000
            Stop-VerifiedService (Get-Registration 'edpp-host') $exe
        }
        Assert-Quiescent
    }
    'PrepareService' {
        # Verify both candidates before either is stopped.
        $old = Get-PreviousInstall 'easytier-desk-host' 'EasyTierDesk' 'etd-host'
        $current = Get-PreviousInstall 'edpp-host' 'EasytierPP' 'edpp-host'
        if ($old) { Remove-PreviousInstall $old }
        if ($current) { Remove-PreviousInstall $current }
        $service = Get-Registration 'edpp-host'
        if ($service) { Stop-VerifiedService $service $exe }
        Assert-Quiescent
    }
    default { throw 'Unknown maintenance action' }
}
