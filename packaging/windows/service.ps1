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
$packageKey = 'HKEY_LOCAL_MACHINE\SOFTWARE\EasytierPP.Package'
$snapshotKey = 'SOFTWARE\EasytierPP.MsiPreflight'
$admins = 'S-1-5-32-544','S-1-5-18'
$trusted = $admins + 'S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464'
$env:PSModulePath = "$system\WindowsPowerShell\v1.0\Modules"

function Assert-SafePath($Path, [switch]$Private, [switch]$PreviousChild) {
    $item = Get-Item -Force -LiteralPath $Path
    if (([int]$item.Attributes -band [int][IO.FileAttributes]::ReparsePoint) -or $item.LinkType -eq 'HardLink') {
        throw "Refusing linked path: $Path"
    }
    $acl = $item.GetAccessControl()
    $owner = $acl.GetOwner([Security.Principal.SecurityIdentifier]).Value
    $descriptor = [Security.AccessControl.RawSecurityDescriptor]::new($acl.GetSecurityDescriptorBinaryForm(), 0)
    if (!$descriptor.DiscretionaryAcl) { throw "Missing ACL: $Path" }
    $restricted = $false
    foreach ($ace in $descriptor.DiscretionaryAcl) {
        # Windows PowerShell 5.1 cannot apply -band to byte-backed enums.
        if ([int]$ace.AceFlags -band [int][Security.AccessControl.AceFlags]::InheritOnly) { continue }
        if ($ace.AceType -ne 'AccessAllowed') { throw "Unknown permission: $Path" }
        $sid = $ace.SecurityIdentifier.Value
        if ($trusted -contains $sid) { continue }
        if ($sid -eq 'S-1-3-4' -and $ace.AccessMask -eq 0x20000) { $restricted = $true; continue }
        $mask = if ($Private) { 0 } else { 0x1200a9 }
        if ($ace.AccessMask -band (-bnot $mask)) { throw "Unsafe permissions: $Path" }
    }
    # Match validate_service_tree: the CLI creates subdirectories such as
    # cores as the installer. OWNER RIGHTS must restrict that owner's access
    # to READ_CONTROL. The install root still requires a trusted owner.
    if ($trusted -notcontains $owner -and (!$restricted -or ($item.PSIsContainer -and !$PreviousChild))) {
        throw "Unsafe owner: $Path"
    }
}

function Assert-SafeTree($Path, [switch]$Previous, [switch]$Child) {
    Assert-SafePath $Path -PreviousChild:($Previous -and $Child)
    foreach ($entry in Get-ChildItem -LiteralPath $Path -Force) {
        if ($entry.PSIsContainer) { Assert-SafeTree $entry.FullName -Previous:$Previous -Child }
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

# Only project recognised fields. In particular, never forward a path, an
# arbitrary display name, or the old host's suggested command line.
function Write-Diagnostic($State, $Source, $Event) {
    try {
        $State.seq++
        $json = ConvertTo-Json -InputObject $Event -Compress
        $data = [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($json))
        $n = [Math]::Ceiling($data.Length / 160)
        for ($i = 0; $i -lt $n; $i++) {
            $piece = $data.Substring(160*$i, [Math]::Min(160, $data.Length-160*$i))
            [Console]::Out.WriteLine("MSID1|$($State.id)|$($State.seq)|$Source|$($i+1)/$n|$piece")
        }
        [Console]::Out.Flush()
    } catch { $State.lost = $true }
}

function Send-Line($State, $Source, $Line) {
    if ($State.seq -ge 1024) { $State.lost = $true; return }
    $event = @{ kind='omitted' }
    if ($Line -cmatch '^blocking: candidate win\.firewall_rule firewall rule (EasyTier etd-[a-f0-9]{8} - (?:TCP|UDP) Protocol \((?:Inbound|Outbound)\)); recorded as ([0-9]{20}),') {
        $event = @{ kind='firewall'; label=$Matches[1]; record=$Matches[2] }
    } elseif ($Line -cmatch '^blocking: candidate (win\.firewall_rule|[^ ]+) .*; recorded as ([0-9]{1,20})(?:,|$)') {
        $event = @{ kind='candidate'; record=$Matches[2].PadLeft(20,'0') }
        if ($Matches[1] -ceq 'win.firewall_rule') { $event.kind='firewall' }
    } elseif ($Line -cmatch '^blocking: candidate ') {
        $event = @{ kind='untracked' }
    } elseif ($Line -cmatch '^blocking: conflict ') {
        $event = @{ kind='conflict' }
        if ($Line -cmatch '\(record ([0-9]{1,20})\)$') { $event.record=$Matches[1].PadLeft(20,'0') }
    } elseif ($Line -cmatch '^blocking: sweep failed:') {
        $event = @{ kind='sweep' }
    } elseif ($Line -cmatch '^blocking: open record ([0-9]{1,20}) ') {
        $event = @{ kind='open'; record=$Matches[1].PadLeft(20,'0') }
        if ($Line -cmatch 'easytier-core\.exe \((Inbound|Outbound)\)') { $event.label = 'easytier-core.exe ' + $Matches[1] }
    } elseif ($Line -cmatch '^product record ([0-9]{20}) \(driver Service \{ name: "(WinDivert|wintun)"') {
        $event = @{ kind='driver'; record=$Matches[1]; label=$Matches[2] }
    } elseif ($Line -match '^blocking: generation .* not closed') {
        $event = @{ kind='generation' }
    } elseif ($Line -match 'service is disabled and ownership data retained') {
        $event = @{ kind='disabled' }
    } elseif ($Line -match '^Reclaim:') { $event = @{ kind='reclaim' } }
    Write-Diagnostic $State $Source $event
}

function Read-Diagnostics($Child, $Timeout) {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $state = @{ id=[guid]::NewGuid().ToString('N'); seq=0; lost=$false }
    $streams = foreach ($name in 'StandardOutput','StandardError') {
        $reader = $Child.$name
        $buf = [char[]]::new(512)
        @{ reader=$reader; name=$name; buf=$buf; tail=''; discard=$false; read=$reader.ReadAsync($buf,0,512) }
    }
    $deadline = $Timeout
    $exited = $false
    while ($clock.ElapsedMilliseconds -lt $deadline) {
        if (!$exited -and $Child.HasExited) {
            $exited = $true
            $deadline = $clock.ElapsedMilliseconds + 2000
        }
        $pending = @()
        foreach ($s in $streams) {
            if (!$s.read) { continue }
            try {
                if ($s.read.IsCompleted) {
                    $count = $s.read.Result
                    $parts = ($s.tail + [string]::new($s.buf,0,$count)) -split "\n"
                    $s.tail = ''
                    for ($i=0; $i -lt $parts.Count; $i++) {
                        if ($parts[$i].Length -gt 4096) { $state.lost=$true; $s.discard=$true }
                        if ($count -and $i -eq $parts.Count-1) {
                            if (!$s.discard) { $s.tail=$parts[$i] }
                        } else {
                            if (!$s.discard -and $parts[$i].Trim()) { Send-Line $state $s.name $parts[$i].Trim() }
                            $s.discard=$false
                        }
                    }
                    if (!$count) { $s.read=$null; continue }
                    $s.read=$s.reader.ReadAsync($s.buf,0,512)
                }
                $pending += $s.read
            } catch { $state.lost=$true; $s.read=$null }
        }
        if ($pending.Count) { [void][Threading.Tasks.Task]::WaitAny([Threading.Tasks.Task[]]$pending,50) }
        elseif ($exited -or $Child.WaitForExit(50)) { break }
    }
    $timeoutHit = !$Child.HasExited
    if ($timeoutHit) { $Child.Kill() }
    $status = if ($timeoutHit) { -1 } else { $Child.ExitCode }
    Write-Diagnostic $state end @{ kind='end'; code=$status; timeout=$timeoutHit; lost=($state.lost -or $pending.Count -gt 0) }
    if ($timeoutHit) { throw 'Previous cleanup timed out' }
    if ($status) { throw "Previous cleanup failed ($status)" }
}

function Invoke-Tool($File, $Arguments, $Timeout, [switch]$Diagnostics) {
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
    $info.StandardErrorEncoding = [Text.Encoding]::UTF8
    $child = [Diagnostics.Process]::Start($info)
    try {
        if ($Diagnostics) { Read-Diagnostics $child $Timeout; return }
        $stdout = $child.StandardOutput.ReadToEndAsync()
        $stderr = $child.StandardError.ReadToEndAsync()
        if (!$child.WaitForExit($Timeout)) {
            $child.Kill()
            throw "Timed out: $File $Arguments"
        }
        if ($Arguments -eq '--host service --json --timeout 2 status') {
            if ($child.ExitCode -eq 3) { return } # IPC still unavailable
            if (!$child.ExitCode) {
                try { return ($stdout.Result | ConvertFrom-Json).host }
                catch { throw 'Invalid service status response' }
            }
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

# MSI serializes execute scripts. Each run overwrites this machine-only
# volatile value before CheckVersions and consumes it before mutation.
function Take-Snapshot {
    $machine = [Microsoft.Win32.Registry]::LocalMachine
    $key = $machine.OpenSubKey($snapshotKey, $true)
    if (!$key) { return }
    try {
        $value = $key.GetValue('Evidence')
        $key.DeleteValue('Evidence', $false)
        $empty = !$key.ValueCount -and !$key.SubKeyCount
    } finally { $key.Dispose() }
    if ($empty) { $machine.DeleteSubKey($snapshotKey, $false) }
    return $value
}

function Get-Identity($Service) {
    if (!$Service) { return 'absent' }
    if ($Service.Name -eq 'easytier-desk-host') {
        $layout = 'legacy'
        $file = "$programs\EasyTierDesk\etd-host.exe"
    } elseif ($Service.PathName -eq """$exe"" run --mode service") {
        $layout = 'package'
        $file = $exe
    } else {
        $layout = 'cli'
        $file = "$programs\EasytierPP\edpp-host.exe"
    }
    Assert-Registration $Service $file
    if ($Service.State -eq 'Stopped' -and !$Service.ProcessId) { return "$($layout):0:0" }
    if ($Service.State -ne 'Running' -or !$Service.ProcessId) { throw 'Service state is changing' }
    $process = [Diagnostics.Process]::GetProcessById($Service.ProcessId)
    try {
        if ($process.MainModule.FileName -ne $file) { throw 'Unexpected running service image' }
        return "$($layout):$($Service.ProcessId):$($process.StartTime.ToFileTimeUtc())"
    } finally { $process.Dispose() }
}

function Get-CheckedRegistration($Name) {
    $service = Get-Registration $Name
    if ((Get-Identity $service) -cne $evidence[$Name]) {
        throw "Service changed after version verification: $Name"
    }
    return $service
}

function Disable-AndStop($Name, $File) {
    $service = Get-CheckedRegistration $Name
    if (!$service) { return }
    Assert-Registration $service $File
    # A clean Windows PowerShell 5.1 session may not have ServiceController loaded.
    Add-Type -AssemblyName System.ServiceProcess
    Invoke-Tool "$system\sc.exe" "config $Name start= disabled" 10000
    $service = Get-CheckedRegistration $Name
    if ($service.StartMode -ne 'Disabled') { throw 'Service restart is not inhibited' }
    Stop-VerifiedService $service $File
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
    $service = Get-CheckedRegistration $Name
    if ($Name -eq 'edpp-host' -and $service -and $service.PathName -eq """$exe"" run --mode service") {
        Assert-Registration $service $exe
        Assert-PackageRank
        return
    }
    if (!$service -and !(Test-Path -LiteralPath $root) -and
        !(Test-Path -LiteralPath "$data\$Folder.maintenance\lifecycle.json") -and
        !(($Folder -eq 'EasyTierDesk') -and (Test-Path -LiteralPath "$data\$Folder"))) { return }
    if ($service) { Assert-Registration $service $file }
    Assert-SafeTree $root -Previous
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
    # Older CLI registrations have no MSI rollback action of their own.
    $mode = $Old.Service.StartMode
    try {
        Disable-AndStop $Old.Name $Old.File
        Remove-PreviousFiles $Old
    } catch {
        if ($mode -in 'Auto','Manual') {
            $service = Get-Registration $Old.Name
            if ($service -and $service.StartMode -eq 'Disabled') {
                Assert-Registration $service $Old.File
                $start = if ($mode -eq 'Auto') { 'auto' } else { 'demand' }
                Invoke-Tool "$system\sc.exe" "config $($Old.Name) start= $start" 10000
            }
        }
        throw
    }
}

function Remove-PreviousFiles($Old) {
    $folder = $Old.Folder
    if ($folder -eq 'EasyTierDesk' -and ((Test-Path -LiteralPath "$data\$folder.session") -or
        (Test-Path -LiteralPath "$data\$folder.results"))) {
        Invoke-Tool $Old.File 'reclaim --mode elevated-session --all-users --purge' 120000 -Diagnostics
    }
    # The old command takes both locks. Its helper may outlive the parent.
    if (!$Old.Service) { $null = Get-CheckedRegistration $Old.Name }
    Invoke-Tool $Old.File 'uninstall' 300000 -Diagnostics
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
    $legacy = Get-Identity (Get-Registration 'easytier-desk-host')
    $current = Get-Identity (Get-Registration 'edpp-host')
    $key = [Microsoft.Win32.Registry]::LocalMachine.CreateSubKey($snapshotKey,
        [Microsoft.Win32.RegistryKeyPermissionCheck]::ReadWriteSubTree,
        [Microsoft.Win32.RegistryOptions]::Volatile)
    try { $key.SetValue('Evidence', "$legacy|$current") } finally { $key.Dispose() }
    return
}
if ($Action -eq 'ClearEvidence') {
    $null = Take-Snapshot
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

if ($Action -in 'PrepareService','StopPackage') {
    $snapshot = Take-Snapshot
    if (!$snapshot -or $snapshot.Split('|').Count -ne 2) { throw 'Missing service snapshot' }
    $legacy, $current = $snapshot.Split('|')
    $evidence = @{ 'easytier-desk-host'=$legacy; 'edpp-host'=$current }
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
        Disable-AndStop 'edpp-host' $exe
        Assert-Quiescent
    }
    'PrepareService' {
        # Verify both candidates before either is stopped.
        $old = Get-PreviousInstall 'easytier-desk-host' 'EasyTierDesk' 'etd-host'
        $current = Get-PreviousInstall 'edpp-host' 'EasytierPP' 'edpp-host'
        if ($old) { Remove-PreviousInstall $old }
        if ($current) { Remove-PreviousInstall $current }
        else { Disable-AndStop 'edpp-host' $exe }
        Assert-Quiescent
    }
    default { throw 'Unknown maintenance action' }
}
