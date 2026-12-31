# Only for disposable BLOCK builds outside the signing session.
# No runtime property or replacement binary is accepted by a release MSI.
if ($env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or $env:ETD_G2_CI -ne '1') { throw 'hosted CI only' }
$child = @'
$gate = $null
try { $gate = [Threading.EventWaitHandle]::OpenExisting('Global\SetupFixture') } catch {}
if ($gate -and $gate.WaitOne(0)) { exit 0 }
[Console]::Out.WriteLine('blocking: candidate win.firewall_rule firewall rule EasyTier etd-403c2d4b - TCP Protocol (Inbound); recorded as 00000000000000000777, present without a matching identity')
[Console]::Out.Flush()
if ($gate -and !$gate.WaitOne(90000)) { exit 8 }
[Console]::Error.WriteLine('blocking: candidate win.firewall_rule firewall rule EasyTier etd-403c2d4b - TCP Protocol (Outbound); recorded as 00000000000000000778, present without a matching identity')
# Prove this attempt actually opened and passed the GUI gate.
if ($gate) { exit 11 }
exit 9
'@
$fixture = @'
if ($Action -eq 'PrepareService') {
    $encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes('DATA'))
    Invoke-Tool "$system\WindowsPowerShell\v1.0\powershell.exe" "-NoProfile -NonInteractive -EncodedCommand $encoded" 120000 -Diagnostics
}
'@
$file = 'packaging/windows/service.ps1'
$script = Get-Content -LiteralPath $file -Raw
$code = $fixture.Replace('DATA',$child.Replace("'","''"))
$marker = 'function Wait-PendingDeletion'
if (!$script.Contains($marker)) { throw 'fixture insertion failed' }
[IO.File]::WriteAllText((Resolve-Path $file).Path, $script.Replace($marker, $code + [Environment]::NewLine + $marker))
