<#
.SYNOPSIS
    Signs programs with Authenticode, for the release workflow.

.DESCRIPTION
    Reads the certificate from the CERT_B64 (base64 PFX) and CERT_PASSWORD environment variables
    and timestamps each signature, so it stays valid after the certificate expires.
#>
param([Parameter(Mandatory, ValueFromRemainingArguments)] [string[]] $Files)

$ErrorActionPreference = 'Stop'
if (-not $env:CERT_B64) { throw 'CERT_B64 is not set.' }
$pfx = Join-Path ([IO.Path]::GetTempPath()) "clink-signing-$PID.pfx"
[IO.File]::WriteAllBytes($pfx, [Convert]::FromBase64String($env:CERT_B64))
try {
    $signtool = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\signtool.exe" |
        Sort-Object FullName | Select-Object -Last 1
    if (-not $signtool) { throw 'signtool.exe was not found; install the Windows SDK.' }
    & $signtool.FullName sign /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 /f $pfx /p $env:CERT_PASSWORD @Files
    if ($LASTEXITCODE -ne 0) { throw "signtool failed with exit code $LASTEXITCODE." }
} finally {
    Remove-Item -LiteralPath $pfx -Force
}
