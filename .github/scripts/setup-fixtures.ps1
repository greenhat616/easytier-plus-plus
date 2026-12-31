# Disposable runner only. Never modify release artifacts or disable trust checks.
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
if ($env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or $env:ETD_G2_CI -ne '1') { throw 'hosted CI only' }
# Only the unsigned BLOCK build references this fixed, protected child.
cargo build --locked --release --manifest-path tools/msi-ca/Cargo.toml --target-dir target --features ci-block --bin setup-block
$fixture = New-Item -Type Directory (Join-Path $env:ProgramFiles 'EasytierSetupFixture')
$child = Copy-Item target/release/setup-block.exe -Destination $fixture.FullName -PassThru
foreach ($item in $fixture, $child) {
    $acl = Get-Acl -LiteralPath $item.FullName
    $acl.SetOwner([Security.Principal.SecurityIdentifier]::new('S-1-5-32-544'))
    Set-Acl -LiteralPath $item.FullName -AclObject $acl
}
$dir = New-Item -Type Directory (Join-Path $env:RUNNER_TEMP 'setup-test')
$cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject 'CN=Disposable Setup CI' -CertStoreLocation Cert:\CurrentUser\My
$public = Export-Certificate -Cert $cert -FilePath "$dir\ci.cer"
Import-Certificate -FilePath $public.FullName -CertStoreLocation Cert:\LocalMachine\Root | Out-Null
$tool = (Get-ChildItem 'C:\Program Files (x86)\Windows Kits\10\bin\*\x64\signtool.exe' | Sort-Object FullName | Select-Object -Last 1).FullName
foreach ($name in 'A','A2','B','BLOCK') {
    $source = [Environment]::GetEnvironmentVariable("ETD_MSI_$name")
    if (!$source) { continue }
    if ((Split-Path $source -Leaf) -notmatch '^easytierpp-(\d+)\.(\d+)\.(\d+)(?:-(beta|rc)\.(\d+))?-x86_64\.msi$') {
        throw 'unexpected fixture name'
    }
    $version = "$($Matches[1]).$($Matches[2]).$($Matches[3])"
    $pre = if ($Matches[4] -eq 'beta') { [int]$Matches[5] } elseif ($Matches[4] -eq 'rc') { 100+[int]$Matches[5] } else { 200 }
    $rank = 'v{0:D3}{1:D3}{2:D5}{3:D3}' -f [int]$Matches[1],[int]$Matches[2],[int]$Matches[3],$pre
    $display = (Split-Path $source -Leaf) -replace '^easytierpp-|(-x86_64\.msi)$',''
    if ($pre -lt 200) { $version += ".$pre" }
    $config = 'packaging/windows/setup/bootstrapper.toml'
    $original = $source.Replace('.msi','-setup.exe')
    if (Test-Path $original) {
        & target/release/pack.exe --verify $source $original $config $display $version $rank
    }
    if ($name -eq 'A' -and $env:ETD_SIGNING_ENABLED -eq 'true') {
        if ((Get-AuthenticodeSignature $original).Status -ne 'Valid') { throw 'release signature' }
        $setup = $original
    } else {
        $msi = Join-Path $dir "$name.msi"
        Copy-Item -LiteralPath $source -Destination $msi
        $setup = Join-Path $dir "$name.exe"
        & $tool sign /fd SHA256 /sha1 $cert.Thumbprint $msi
        & target/release/pack.exe target/release/stub.exe $msi $setup $config $display $version $rank
        & $tool sign /fd SHA256 /sha1 $cert.Thumbprint $setup
        & target/release/pack.exe --verify-signed $msi $setup $config $display $version $rank
    }
    [Environment]::SetEnvironmentVariable("ETD_SETUP_$name",$setup)
    "ETD_SETUP_$name=$setup" >> $env:GITHUB_ENV
}
