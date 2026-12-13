<#
.SYNOPSIS
    Builds the release files of clink MCP into dist/.

.DESCRIPTION
    Produces, for tag v<version> (the version in Cargo.toml):
      clink-mcp-<tag>-setup.exe         graphical per-user installer (NSIS)
      clink-mcp-<tag>-windows-x64.zip   portable copy: clink.exe, README.md, LICENSE
      clink-mcp-<tag>-install.ps1       the URL installer, for this release
      install.ps1                       the same script under its usual name
      SHA256SUMS.txt                    checksums of all of the above

    The release workflow signs SHA256SUMS.txt afterwards. Needs NSIS (makensis) on PATH or in
    its default folder.

.PARAMETER NoBuild
    Package target\release\clink.exe as it is instead of building it first.

.PARAMETER ChecksumsOnly
    Only write SHA256SUMS.txt again for the files already in -OutDir, for example after signing
    the setup program.

.PARAMETER OutDir
    Where to write the files. Defaults to dist\ in the repository. Its contents are replaced.
#>
[CmdletBinding()]
param(
    [switch] $NoBuild,
    [switch] $ChecksumsOnly,
    [string] $OutDir
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$root = Split-Path -Parent $PSScriptRoot
if (-not $OutDir) { $OutDir = Join-Path $root 'dist' }

function Invoke-Native([string] $File, [string[]] $Arguments) {
    & $File @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$File failed with exit code $LASTEXITCODE." }
}

function Find-Makensis {
    $command = Get-Command makensis.exe -ErrorAction SilentlyContinue
    if ($command) { return $command.Source }
    foreach ($base in ${env:ProgramFiles(x86)}, $env:ProgramFiles) {
        if (-not $base) { continue }
        $candidate = Join-Path $base 'NSIS\makensis.exe'
        if (Test-Path -LiteralPath $candidate) { return $candidate }
    }
    throw 'makensis.exe was not found. Install NSIS (https://nsis.sourceforge.io) or add it to PATH.'
}

# sha256sum format ("<hex>  <name>"), read by install.ps1 and by clink's updater.
function Write-Checksums([string] $Dir) {
    $lines = Get-ChildItem -LiteralPath $Dir -File | Where-Object { $_.Name -notlike 'SHA256SUMS*' } |
        Sort-Object Name | ForEach-Object {
            "$((Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant())  $($_.Name)"
        }
    [IO.File]::WriteAllText((Join-Path $Dir 'SHA256SUMS.txt'), (($lines -join "`n") + "`n"))
}

if ($ChecksumsOnly) {
    Write-Checksums $OutDir
    return
}

Push-Location $root
try {
    $metadata = cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json
    if ($LASTEXITCODE -ne 0) { throw 'cargo metadata failed.' }
    $version = ($metadata.packages | Where-Object { $_.name -eq 'clink' }).version
    $tag = "v$version"
    # Windows version resources only take numbers: 1.2.3-rc.1 becomes 1.2.3.0.
    $numeric = (($version -split '[-+]', 2)[0]) + '.0'

    if (-not $NoBuild) { Invoke-Native cargo @('build', '--release', '--locked') }
    $exe = Join-Path $root 'target\release\clink.exe'
    if (-not (Test-Path -LiteralPath $exe)) { throw "$exe does not exist; build it first." }

    if (Test-Path -LiteralPath $OutDir) { Remove-Item -LiteralPath $OutDir -Recurse -Force }
    New-Item -ItemType Directory -Path $OutDir | Out-Null
    $OutDir = (Resolve-Path -LiteralPath $OutDir).ProviderPath

    $setup = Join-Path $OutDir "clink-mcp-$tag-setup.exe"
    Invoke-Native (Find-Makensis) @(
        '/V2', '/INPUTCHARSET', 'UTF8',
        "/DVERSION=$version", "/DNUMERIC_VERSION=$numeric",
        "/DSOURCE_DIR=$(Split-Path -Parent $exe)", "/DOUTFILE=$setup",
        (Join-Path $root 'packaging\clink.nsi')
    )

    $staging = Join-Path ([IO.Path]::GetTempPath()) "clink-mcp-package-$PID"
    New-Item -ItemType Directory -Path $staging -Force | Out-Null
    try {
        Copy-Item -LiteralPath $exe, (Join-Path $root 'README.md'), (Join-Path $root 'LICENSE') -Destination $staging
        $zip = Join-Path $OutDir "clink-mcp-$tag-windows-x64.zip"
        Compress-Archive -Path (Join-Path $staging '*') -DestinationPath $zip
    } finally {
        Remove-Item -LiteralPath $staging -Recurse -Force
    }

    Copy-Item -LiteralPath (Join-Path $root 'install.ps1') -Destination (Join-Path $OutDir "clink-mcp-$tag-install.ps1")
    Copy-Item -LiteralPath (Join-Path $root 'install.ps1') -Destination (Join-Path $OutDir 'install.ps1')

    Write-Checksums $OutDir

    Get-ChildItem -LiteralPath $OutDir | Format-Table Name, Length -AutoSize | Out-String | Write-Host
} finally {
    Pop-Location
}
