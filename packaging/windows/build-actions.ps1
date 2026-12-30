# Embed the maintenance script in the MSI, independent of installed files.
# Compress before -EncodedCommand to stay inside the CreateProcess limit.
param([string]$Version, [string]$OutputFile)
$ErrorActionPreference = 'Stop'
$source = [IO.File]::ReadAllBytes((Join-Path $PSScriptRoot 'service.ps1'))
$buffer = [IO.MemoryStream]::new()
$stream = [IO.Compression.GZipStream]::new($buffer, [IO.Compression.CompressionMode]::Compress)
$stream.Write($source, 0, $source.Length)
$stream.Dispose()
$data = [Convert]::ToBase64String($buffer.ToArray())
$lines = foreach ($action in 'ClearEvidence','WaitForDeletion','CheckInstalledRank','PrepareService','StopPackage',
    'RollbackAuto','RollbackManual','CleanupRuntime','ProtectPayload','VerifyServing') {
    $command = @'
$ErrorActionPreference = 'Stop'
try {
    $source = [IO.MemoryStream]::new([Convert]::FromBase64String('DATA'))
    $stream = [IO.Compression.GZipStream]::new($source, [IO.Compression.CompressionMode]::Decompress)
    & ([scriptblock]::Create([IO.StreamReader]::new($stream).ReadToEnd())) 'ACTION' 'VERSION'
} catch {
    # EncodedCommand serializes uncaught errors as CLIXML. WixQuietExec
    # only sees its header. Emit one line without the command or stack.
    $message = $_.Exception.Message -replace '[\r\n]+', ' '
    if ($message.Length -gt 512 -or $message -match '(?i)users[\\/]|password|secret|token') { $message = 'See diagnostic events' }
    [Console]::Out.WriteLine("ACTION failed at line $($_.InvocationInfo.ScriptLineNumber): $message")
    exit 1
}
'@
    $command = $command.Replace('ACTION', $action).Replace('VERSION', $Version).Replace('DATA', $data)
    $encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($command))
    if ($encoded.Length -gt 31000) { throw "Maintenance command too long" }
    '<?define ' + $action + '="' + $encoded + '"?>'
}
@('<Include xmlns="http://wixtoolset.org/schemas/v4/wxs">') + $lines + '</Include>' |
    Set-Content -LiteralPath $OutputFile -Encoding ASCII
