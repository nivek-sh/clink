<#
.SYNOPSIS
    Installs, updates or removes clink for the current user.

.DESCRIPTION
    By default clink is copied to %LOCALAPPDATA%\Programs\clink, which needs no administrator
    rights. Run the script again to update.

    With -UiAccess it is installed under Program Files instead, together with a signed copy that
    can stay above the taskbar and other always-on-top windows. Windows only grants that privilege
    to signed programs, so this creates a code-signing certificate on this computer, trusts it
    machine-wide and deletes its private key as soon as the copy is signed, so that it can never
    sign anything else. Needs administrator approval. -Uninstall removes the certificate.

.PARAMETER UiAccess
    Install the signed always-above copy under Program Files.

.PARAMETER Autostart
    Start clink when you sign in. It can also be changed from the tray menu.

.PARAMETER Uninstall
    Remove clink. Your settings in %APPDATA%\clink are kept.

.PARAMETER Source
    clink.exe to install. Defaults to the one next to this script, or the release build.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File install.ps1 -Autostart
#>
[CmdletBinding(DefaultParameterSetName = 'Install')]
param(
    [Parameter(ParameterSetName = 'Install')] [switch] $UiAccess,
    [Parameter(ParameterSetName = 'Install')] [switch] $Autostart,
    [Parameter(ParameterSetName = 'Install')] [string] $Source,
    [Parameter(ParameterSetName = 'Uninstall', Mandatory)] [switch] $Uninstall,
    # Internal: the part that runs with administrator rights.
    [switch] $Elevated
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 2

$CertificateSubject = 'CN=clink local code signing'
$MachineDir = Join-Path $(if ($env:ProgramW6432) { $env:ProgramW6432 } else { $env:ProgramFiles }) 'clink'
$UserDir = Join-Path $env:LOCALAPPDATA 'Programs\clink'
$RunKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$ApprovedKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run'
$UninstallKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\clink'
$Shortcut = Join-Path ([Environment]::GetFolderPath('Programs')) 'clink.lnk'

function Find-Source {
    if ($Source) { return (Resolve-Path -LiteralPath $Source).ProviderPath }
    $candidates = @(
        (Join-Path $PSScriptRoot 'clink.exe'),
        (Join-Path $PSScriptRoot '..\target\release\clink.exe')
    )
    foreach ($candidate in $candidates) {
        if (Test-Path -LiteralPath $candidate) { return (Resolve-Path -LiteralPath $candidate).ProviderPath }
    }
    throw 'clink.exe was not found. Build it with "cargo build --release" or pass -Source.'
}

# Stops the processes running from $Dir. MCP sessions ("clink.exe mcp") belong to running agents,
# so they are left alone unless -IncludeSessions is given.
function Stop-Clink([string] $Dir, [switch] $IncludeSessions) {
    $processes = Get-CimInstance Win32_Process -Filter "Name = 'clink.exe' OR Name = 'clink-overlay.exe'" |
        Where-Object { $_.ExecutablePath -and (Split-Path $_.ExecutablePath) -eq $Dir } |
        Where-Object { $IncludeSessions -or $_.CommandLine -notmatch '\smcp\s*$' }
    foreach ($process in $processes) {
        Stop-Process -Id $process.ProcessId -Force -ErrorAction SilentlyContinue
        Wait-Process -Id $process.ProcessId -Timeout 10 -ErrorAction SilentlyContinue
    }
}

# Frees the name of an executable. Windows lets a running one be renamed, but not deleted.
function Remove-Executable([string] $Path) {
    if (-not (Test-Path -LiteralPath $Path)) { return }
    try {
        Remove-Item -LiteralPath $Path -Force
    } catch {
        Move-Item -LiteralPath $Path -Destination "$Path.$([guid]::NewGuid().ToString('N')).old"
    }
}

function Copy-Clink([string] $Exe, [string] $Dir) {
    New-Item -ItemType Directory -Path $Dir -Force | Out-Null
    Stop-Clink $Dir
    # Left by earlier updates; still locked while an agent session is using them.
    Get-ChildItem -LiteralPath $Dir -Filter '*.old' | Remove-Item -Force -ErrorAction SilentlyContinue
    $target = Join-Path $Dir 'clink.exe'
    if ($Exe -ne $target) {
        Remove-Executable $target
        Copy-Item -LiteralPath $Exe -Destination $target
    }
    $script = Join-Path $Dir 'install.ps1'
    if ($PSCommandPath -ne $script) { Copy-Item -LiteralPath $PSCommandPath -Destination $script -Force }
}

# Writes a copy of clink.exe whose manifest requests UIAccess.
function New-UiAccessCopy([string] $Exe, [string] $Destination) {
    # Latin-1 maps every byte to one character, so the file survives the round trip unchanged.
    $encoding = [Text.Encoding]::GetEncoding(28591)
    $content = $encoding.GetString([IO.File]::ReadAllBytes($Exe))
    $old = 'uiAccess="false"'
    $new = 'uiAccess="true" '
    $index = $content.IndexOf($old, [StringComparison]::Ordinal)
    if ($index -lt 0 -or $content.IndexOf($old, $index + 1, [StringComparison]::Ordinal) -ge 0) {
        throw "Could not find the UIAccess setting in the manifest of $Exe."
    }
    $content = $content.Remove($index, $old.Length).Insert($index, $new)
    [IO.File]::WriteAllBytes($Destination, $encoding.GetBytes($content))
}

function Remove-ClinkCertificates {
    foreach ($store in 'My', 'Root') {
        Get-ChildItem "Cert:\LocalMachine\$store" |
            Where-Object { $_.Subject -eq $CertificateSubject } |
            ForEach-Object {
                $arguments = @{ LiteralPath = $_.PSPath; Force = $true }
                if ($_.HasPrivateKey) { $arguments.DeleteKey = $true }
                Remove-Item @arguments
            }
    }
}

# Signs $Path with a new certificate that can sign nothing else afterwards: it is not a certificate
# authority and its private key is deleted before this function returns.
function Protect-Executable([string] $Path) {
    Remove-ClinkCertificates
    $certificate = New-SelfSignedCertificate -Type CodeSigningCert -Subject $CertificateSubject `
        -CertStoreLocation 'Cert:\LocalMachine\My' -KeyExportPolicy NonExportable `
        -KeyUsage DigitalSignature -NotAfter (Get-Date).AddYears(20) `
        -TextExtension @('2.5.29.19={critical}{text}ca=0')
    try {
        $public = New-Object Security.Cryptography.X509Certificates.X509Certificate2 (, $certificate.RawData)
        $root = New-Object Security.Cryptography.X509Certificates.X509Store 'Root', 'LocalMachine'
        $root.Open('ReadWrite')
        try { $root.Add($public) } finally { $root.Close() }
        Set-AuthenticodeSignature -FilePath $Path -Certificate $certificate -HashAlgorithm SHA256 | Out-Null
    } finally {
        Remove-Item -LiteralPath $certificate.PSPath -DeleteKey -Force
    }
    $signature = Get-AuthenticodeSignature -FilePath $Path
    if ($signature.Status -ne 'Valid') {
        throw "Windows does not accept the signature of ${Path}: $($signature.StatusMessage)"
    }
}

function Remove-Files([string] $Dir) {
    Stop-Clink $Dir -IncludeSessions
    # Windows may keep an executable locked for a moment after its process ends.
    for ($attempt = 1; ; $attempt++) {
        try {
            Remove-Item -LiteralPath $Dir -Recurse -Force
            return
        } catch {
            if ($attempt -eq 20) { throw }
            Start-Sleep -Milliseconds 250
        }
    }
}

function Invoke-Elevated([string[]] $Arguments) {
    Write-Host 'Waiting for administrator approval...'
    $all = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', "`"$PSCommandPath`"", '-Elevated') + $Arguments
    $process = Start-Process powershell.exe -Verb RunAs -Wait -PassThru -ArgumentList $all
    if ($process.ExitCode -ne 0) { throw 'The administrator step failed.' }
}

function Invoke-ElevatedStep {
    if ($Uninstall) {
        Remove-Files $MachineDir
        Remove-ClinkCertificates
        return
    }
    Copy-Clink $Source $MachineDir
    $copy = Join-Path $MachineDir 'clink-overlay.exe'
    Remove-Executable $copy
    try {
        New-UiAccessCopy (Join-Path $MachineDir 'clink.exe') $copy
        Protect-Executable $copy
    } catch {
        # clink.exe still works on its own, but a copy that cannot start would get in its way.
        Remove-Item -LiteralPath $copy -Force -ErrorAction SilentlyContinue
        Remove-ClinkCertificates
        throw
    }
}

function Install-Clink {
    $exe = Find-Source
    $dir, $other = if ($UiAccess) { $MachineDir, $UserDir } else { $UserDir, $MachineDir }
    if (Test-Path -LiteralPath (Join-Path $other 'clink.exe')) {
        throw "clink is already installed in $other. Run this script with -Uninstall first to switch."
    }
    if ($UiAccess) { Invoke-Elevated '-UiAccess', '-Source', "`"$exe`"" } else { Copy-Clink $exe $dir }

    $installed = Join-Path $dir 'clink.exe'
    $link = (New-Object -ComObject WScript.Shell).CreateShortcut($Shortcut)
    $link.TargetPath = $installed
    $link.WorkingDirectory = $dir
    $link.Description = 'Always-on-top questions and notifications from your AI agents'
    $link.Save()

    New-Item -Path $UninstallKey -Force | Out-Null
    $script = Join-Path $dir 'install.ps1'
    $entries = @{
        DisplayName     = 'clink'
        DisplayVersion  = (Get-Item -LiteralPath $installed).VersionInfo.ProductVersion
        DisplayIcon     = $installed
        Publisher       = 'clink contributors'
        InstallLocation = $dir
        UninstallString = "powershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$script`" -Uninstall"
    }
    foreach ($name in $entries.Keys) {
        New-ItemProperty -Path $UninstallKey -Name $name -Value $entries[$name] | Out-Null
    }
    foreach ($name in 'NoModify', 'NoRepair') {
        New-ItemProperty -Path $UninstallKey -Name $name -Value 1 -PropertyType DWord | Out-Null
    }

    if ($Autostart) {
        New-Item -Path $RunKey -ErrorAction SilentlyContinue | Out-Null
        Set-ItemProperty -Path $RunKey -Name 'clink' -Value "`"$installed`""
        Remove-ItemProperty -Path $ApprovedKey -Name 'clink' -ErrorAction SilentlyContinue
    }

    Start-Process -FilePath $installed -WorkingDirectory $dir
    Write-Host "clink is installed in $dir and running in the system tray."
    Write-Host ''
    Write-Host 'To connect Claude Code:'
    Write-Host "    claude mcp add --scope user clink -- `"$installed`" mcp"
    Write-Host 'For T3 Code and other clients, see docs/SETUP.md in the repository.'
}

function Uninstall-Clink {
    $found = $false
    if (Test-Path -LiteralPath $UserDir) {
        Remove-Files $UserDir
        $found = $true
    }
    if (Test-Path -LiteralPath $MachineDir) {
        Invoke-Elevated '-Uninstall'
        $found = $true
    }
    Remove-Item -LiteralPath $Shortcut -Force -ErrorAction SilentlyContinue
    Remove-Item -Path $UninstallKey -Recurse -Force -ErrorAction SilentlyContinue
    $run = Get-ItemProperty -Path $RunKey -Name 'clink' -ErrorAction SilentlyContinue
    if ($run -and $run.clink -in "`"$UserDir\clink.exe`"", "`"$MachineDir\clink.exe`"") {
        Remove-ItemProperty -Path $RunKey -Name 'clink'
    }

    if (-not $found) {
        Write-Host 'clink is not installed.'
        return
    }
    Write-Host 'clink was removed. Your settings are still in %APPDATA%\clink.'
    Write-Host 'Remember to remove it from your AI clients too, e.g.: claude mcp remove --scope user clink'
}

if ($Elevated) {
    try {
        Invoke-ElevatedStep
    } catch {
        Write-Host $_ -ForegroundColor Red
        Read-Host 'Press Enter to close' | Out-Null
        exit 1
    }
} elseif ($Uninstall) {
    Uninstall-Clink
} else {
    Install-Clink
}
