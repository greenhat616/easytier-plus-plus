# Extract just the two pure projections. Never execute service.ps1's action body.
$ErrorActionPreference = 'Stop'
$source = Get-Content -Raw -LiteralPath 'packaging/windows/service.ps1'
$start = $source.IndexOf('function Write-Diagnostic')
$end = $source.IndexOf('function Read-Diagnostics')
. ([scriptblock]::Create($source.Substring($start, $end - $start)))
$cases = @(
    ,@('blocking: candidate win.firewall_rule firewall rule EasyTier etd-403c2d4b - TCP Protocol (Inbound); recorded as 00000000000000000777, present without a matching identity','firewall','00000000000000000777')
    ,@('blocking: candidate win.firewall_rule firewall rule EasyTier etd-403c2d4b - TCP Protocol (Outbound); recorded as 00000000000000000778, present without a matching identity','firewall','00000000000000000778')
    ,@('blocking: candidate win.registry registry key HKLM\SOFTWARE\EasyTier\MagicDNS; recorded as 9','candidate','00000000000000000009')
    ,@('blocking: candidate win.interface interface etd-fixture; found by the product prefix','untracked','')
    ,@('blocking: conflict win.firewall_rule firewall rule EasyTier etd0a1b2c3d - Inbound; the name now belongs to another object (record 3)','conflict','00000000000000000003')
    ,@('blocking: sweep failed: indeterminate','sweep','')
    ,@('unknown free text','omitted','')
)
$state = @{ id=[guid]::NewGuid().ToString('N'); seq=0; lost=$false }
foreach ($case in $cases) {
    $writer = [IO.StringWriter]::new()
    $old = [Console]::Out
    try {
        [Console]::SetOut($writer)
        Send-Line $state StandardError $case[0]
    } finally { [Console]::SetOut($old) }
    $parts = $writer.ToString().Trim() -split '\r?\n' | ForEach-Object { ($_ -split '\|')[-1] }
    $json = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String(($parts -join '')))
    $event = ConvertFrom-Json $json
    if ($state.lost -or $event.kind -cne $case[1] -or [string]$event.record -cne $case[2] -or
        $json -match 'HKLM|etd-fixture|indeterminate|free text') { throw "Projection failed at event $($state.seq)" }
}
Write-Output "Verified $($state.seq) diagnostic projections."
