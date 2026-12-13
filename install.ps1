<#
.SYNOPSIS
    Installs, updates, or uninstalls clink MCP for the current user.

.DESCRIPTION
    Downloads the setup program of a clink MCP release from GitHub (or reads it from -SourceDir),
    checks it, and runs it silently. Nothing runs before these checks pass:
      - SHA256SUMS.txt must carry a minisign signature from the clink MCP release key;
      - the setup program must match its SHA-256 checksum in that file.

    clink MCP is installed to %LOCALAPPDATA%\Programs\clink-mcp and needs no administrator rights.
    Running the script again updates it; your settings in %APPDATA%\clink-mcp are kept.

    Latest release:
        irm https://raw.githubusercontent.com/nivek-sh/clink/master/install.ps1 | iex

    A specific release, or other options:
        & ([scriptblock]::Create((irm https://raw.githubusercontent.com/nivek-sh/clink/master/install.ps1))) -Version v1.0.0

    The quick install runs this script without checking it first. Each release also publishes it as
    clink-mcp-<tag>-install.ps1, listed in the signed SHA256SUMS.txt.

.PARAMETER Version
    Release tag to install, such as v1.0.0. Defaults to the newest stable release.

.PARAMETER Prerelease
    Install the newest release even if it is a prerelease.

.PARAMETER Autostart
    Start clink MCP with Windows. Without it, an earlier choice is kept. It can be changed at any
    time in clink's settings.

.PARAMETER NoLaunch
    Do not start clink MCP after installing it.

.PARAMETER InstallDir
    Installation folder. Defaults to %LOCALAPPDATA%\Programs\clink-mcp, or the current one when
    clink MCP is already installed.

.PARAMETER Uninstall
    Remove clink MCP. Your settings in %APPDATA%\clink-mcp are kept.

.PARAMETER SourceDir
    Install from a local folder holding clink-mcp-<tag>-setup.exe, SHA256SUMS.txt and
    SHA256SUMS.txt.minisig instead of downloading them. The same checks run.

.PARAMETER PublicKey
    Minisign public key (base64) to trust instead of the official release key, for forks that sign
    their own releases.
#>
[CmdletBinding()]
param(
    [string] $Version,
    [switch] $Prerelease,
    [switch] $Autostart,
    [switch] $NoLaunch,
    [string] $InstallDir,
    [switch] $Uninstall,
    [string] $SourceDir,
    [string] $PublicKey
)

# Run in a child scope so `irm | iex` does not change the caller's session settings.
& {
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
Set-StrictMode -Version Latest

$Product = 'clink MCP'
$AppId = 'clink-mcp'
$Repo = 'nivek-sh/clink'
$UninstallKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\$AppId"
$ChecksumsAsset = 'SHA256SUMS.txt'
$ChecksumsSignatureAsset = 'SHA256SUMS.txt.minisig'
# The key in keys/minisign.pub, which clink.exe embeds too; a test compares them. Empty until
# releases are signed: then only the SHA-256 checksum is checked.
$ReleasePublicKey = 'RWQBJHYi3q03OSermevn3aO8VlXsj61rQ7VC/KJPRemvST2L8iviKz3y'

function Write-Step([string] $Message) {
    Write-Host "==> $Message" -ForegroundColor Cyan
}


# Checks minisign signatures in the "ED" variant: Ed25519 over a BLAKE2b-512
# hash. Neither .NET Framework (Windows PowerShell 5.1) nor the .NET of
# PowerShell 7 offers Ed25519 or BLAKE2b, and downloading a tool to do the check
# would mean trusting that tool unchecked. So this compiles a small verifier
# with the BigInteger and SHA512 of .NET. It handles public data only, so it
# does not need to run in constant time.
function Initialize-MinisignVerifier {
    if ('Clink.ReleaseVerifier.Minisign' -as [type]) {
        return
    }
    $refs = @(
        [System.Numerics.BigInteger].Assembly.Location,
        [System.Security.Cryptography.SHA512].Assembly.Location
    ) | Where-Object { $_ } | Select-Object -Unique

    Add-Type -ReferencedAssemblies $refs -TypeDefinition @'
using System;
using System.IO;
using System.Numerics;
using System.Security.Cryptography;
using System.Text;

namespace Clink.ReleaseVerifier {
    public static class Minisign {
        private static readonly ulong[] Blake2bIv = new ulong[] {
            0x6a09e667f3bcc908UL, 0xbb67ae8584caa73bUL,
            0x3c6ef372fe94f82bUL, 0xa54ff53a5f1d36f1UL,
            0x510e527fade682d1UL, 0x9b05688c2b3e6c1fUL,
            0x1f83d9abfb41bd6bUL, 0x5be0cd19137e2179UL
        };

        private static readonly byte[,] Blake2bSigma = new byte[,] {
            {  0,  1,  2,  3,  4,  5,  6,  7,  8,  9, 10, 11, 12, 13, 14, 15 },
            { 14, 10,  4,  8,  9, 15, 13,  6,  1, 12,  0,  2, 11,  7,  5,  3 },
            { 11,  8, 12,  0,  5,  2, 15, 13, 10, 14,  3,  6,  7,  1,  9,  4 },
            {  7,  9,  3,  1, 13, 12, 11, 14,  2,  6,  5, 10,  4,  0, 15,  8 },
            {  9,  0,  5,  7,  2,  4, 10, 15, 14,  1, 11, 12,  6,  8,  3, 13 },
            {  2, 12,  6, 10,  0, 11,  8,  3,  4, 13,  7,  5, 15, 14,  1,  9 },
            { 12,  5,  1, 15, 14, 13,  4, 10,  0,  7,  6,  3,  9,  2,  8, 11 },
            { 13, 11,  7, 14, 12,  1,  3,  9,  5,  0, 15,  4,  8,  6,  2, 10 },
            {  6, 15, 14,  9, 11,  3,  0,  8, 12,  2, 13,  7,  1,  4, 10,  5 },
            { 10,  2,  8,  4,  7,  6,  1,  5, 15, 11,  9, 14,  3, 12, 13,  0 },
            {  0,  1,  2,  3,  4,  5,  6,  7,  8,  9, 10, 11, 12, 13, 14, 15 },
            { 14, 10,  4,  8,  9, 15, 13,  6,  1, 12,  0,  2, 11,  7,  5,  3 }
        };

        private static readonly BigInteger P = (BigInteger.One << 255) - new BigInteger(19);
        private static readonly BigInteger L = (BigInteger.One << 252) + BigInteger.Parse("27742317777372353535851937790883648493");
        private static readonly BigInteger D = ModP(new BigInteger(-121665) * BigInteger.ModPow(new BigInteger(121666), P - 2, P));
        private static readonly BigInteger D2 = ModP(D * 2);
        private static readonly BigInteger SqrtM1 = BigInteger.ModPow(new BigInteger(2), (P - 1) / 4, P);
        private static readonly Point BasePoint = MakeBasePoint();
        private static readonly Point Neutral = new Point(BigInteger.Zero, BigInteger.One, BigInteger.One, BigInteger.Zero);

        private struct Point {
            public BigInteger X;
            public BigInteger Y;
            public BigInteger Z;
            public BigInteger T;

            public Point(BigInteger x, BigInteger y, BigInteger z, BigInteger t) {
                X = x;
                Y = y;
                Z = z;
                T = t;
            }
        }

        private static Point MakeBasePoint() {
            BigInteger by = ModP(new BigInteger(4) * BigInteger.ModPow(new BigInteger(5), P - 2, P));
            BigInteger bx = BigInteger.Parse("15112221349535400772501151409588531511454012693041857206046113283949847762202");
            return new Point(bx, by, BigInteger.One, ModP(bx * by));
        }

        private static BigInteger ModP(BigInteger x) {
            BigInteger r = x % P;
            return r.Sign < 0 ? r + P : r;
        }

        private static BigInteger FromLittleEndianUnsigned(byte[] src, int offset, int length) {
            byte[] buf = new byte[length + 1];
            Buffer.BlockCopy(src, offset, buf, 0, length);
            return new BigInteger(buf);
        }

        private static ulong Rotr64(ulong x, int n) {
            return (x >> n) | (x << (64 - n));
        }

        private static void Blake2bG(ulong[] v, int a, int b, int c, int d, ulong x, ulong y) {
            unchecked {
                v[a] = v[a] + v[b] + x;
                v[d] = Rotr64(v[d] ^ v[a], 32);
                v[c] = v[c] + v[d];
                v[b] = Rotr64(v[b] ^ v[c], 24);
                v[a] = v[a] + v[b] + y;
                v[d] = Rotr64(v[d] ^ v[a], 16);
                v[c] = v[c] + v[d];
                v[b] = Rotr64(v[b] ^ v[c], 63);
            }
        }

        private static void Blake2bCompress(ulong[] h, byte[] block, ulong t0, ulong t1, bool last) {
            ulong[] m = new ulong[16];
            for (int i = 0; i < 16; i++) {
                int o = i * 8;
                m[i] = ((ulong)block[o])
                    | ((ulong)block[o + 1] << 8)
                    | ((ulong)block[o + 2] << 16)
                    | ((ulong)block[o + 3] << 24)
                    | ((ulong)block[o + 4] << 32)
                    | ((ulong)block[o + 5] << 40)
                    | ((ulong)block[o + 6] << 48)
                    | ((ulong)block[o + 7] << 56);
            }

            ulong[] v = new ulong[16];
            for (int i = 0; i < 8; i++) {
                v[i] = h[i];
                v[i + 8] = Blake2bIv[i];
            }
            v[12] ^= t0;
            v[13] ^= t1;
            if (last) {
                v[14] = ~v[14];
            }

            for (int r = 0; r < 12; r++) {
                Blake2bG(v, 0, 4,  8, 12, m[Blake2bSigma[r,  0]], m[Blake2bSigma[r,  1]]);
                Blake2bG(v, 1, 5,  9, 13, m[Blake2bSigma[r,  2]], m[Blake2bSigma[r,  3]]);
                Blake2bG(v, 2, 6, 10, 14, m[Blake2bSigma[r,  4]], m[Blake2bSigma[r,  5]]);
                Blake2bG(v, 3, 7, 11, 15, m[Blake2bSigma[r,  6]], m[Blake2bSigma[r,  7]]);
                Blake2bG(v, 0, 5, 10, 15, m[Blake2bSigma[r,  8]], m[Blake2bSigma[r,  9]]);
                Blake2bG(v, 1, 6, 11, 12, m[Blake2bSigma[r, 10]], m[Blake2bSigma[r, 11]]);
                Blake2bG(v, 2, 7,  8, 13, m[Blake2bSigma[r, 12]], m[Blake2bSigma[r, 13]]);
                Blake2bG(v, 3, 4,  9, 14, m[Blake2bSigma[r, 14]], m[Blake2bSigma[r, 15]]);
            }

            for (int i = 0; i < 8; i++) {
                h[i] ^= v[i] ^ v[i + 8];
            }
        }

        public static byte[] Blake2b512(byte[] data) {
            ulong[] h = new ulong[8];
            Array.Copy(Blake2bIv, h, 8);
            h[0] ^= 0x01010040UL; // fanout=1, depth=1, key_len=0, digest_len=64

            byte[] block = new byte[128];
            ulong t0 = 0;
            ulong t1 = 0;

            if (data.Length == 0) {
                Blake2bCompress(h, block, 0, 0, true);
            } else {
                int offset = 0;
                while (data.Length - offset > 128) {
                    Buffer.BlockCopy(data, offset, block, 0, 128);
                    unchecked {
                        t0 += 128;
                        if (t0 < 128) {
                            t1 += 1;
                        }
                    }
                    Blake2bCompress(h, block, t0, t1, false);
                    offset += 128;
                }
                int rem = data.Length - offset;
                Array.Clear(block, 0, 128);
                Buffer.BlockCopy(data, offset, block, 0, rem);
                unchecked {
                    t0 += (ulong)rem;
                    if (t0 < (ulong)rem) {
                        t1 += 1;
                    }
                }
                Blake2bCompress(h, block, t0, t1, true);
            }

            byte[] digest = new byte[64];
            for (int i = 0; i < 8; i++) {
                ulong w = h[i];
                int o = i * 8;
                digest[o]     = (byte)(w);
                digest[o + 1] = (byte)(w >> 8);
                digest[o + 2] = (byte)(w >> 16);
                digest[o + 3] = (byte)(w >> 24);
                digest[o + 4] = (byte)(w >> 32);
                digest[o + 5] = (byte)(w >> 40);
                digest[o + 6] = (byte)(w >> 48);
                digest[o + 7] = (byte)(w >> 56);
            }
            return digest;
        }

        private static bool DecodePoint(byte[] src, int offset, out Point pt) {
            pt = Neutral;
            byte[] buf = new byte[33];
            Buffer.BlockCopy(src, offset, buf, 0, 32);
            int sign = (buf[31] >> 7) & 1;
            buf[31] &= 0x7F;
            BigInteger y = new BigInteger(buf);
            if (y >= P) {
                return false;
            }

            BigInteger y2 = ModP(y * y);
            BigInteger u = ModP(y2 - BigInteger.One);
            BigInteger v = ModP(D * y2 + BigInteger.One);
            BigInteger x2 = ModP(u * BigInteger.ModPow(v, P - 2, P));

            BigInteger x;
            if (x2.IsZero) {
                if (sign == 1) {
                    return false;
                }
                x = BigInteger.Zero;
            } else {
                x = BigInteger.ModPow(x2, (P + 3) / 8, P);
                if (ModP(x * x) != x2) {
                    x = ModP(x * SqrtM1);
                    if (ModP(x * x) != x2) {
                        return false;
                    }
                }
                if ((x.IsEven ? 0 : 1) != sign) {
                    x = P - x;
                }
            }

            pt = new Point(x, y, BigInteger.One, ModP(x * y));
            return true;
        }

        private static Point Add(Point p1, Point p2) {
            BigInteger a = ModP((p1.Y - p1.X) * (p2.Y - p2.X));
            BigInteger b = ModP((p1.Y + p1.X) * (p2.Y + p2.X));
            BigInteger c = ModP(p1.T * D2 * p2.T);
            BigInteger d = ModP(p1.Z * 2 * p2.Z);
            BigInteger e = ModP(b - a);
            BigInteger f = ModP(d - c);
            BigInteger g = ModP(d + c);
            BigInteger h = ModP(b + a);
            return new Point(ModP(e * f), ModP(g * h), ModP(f * g), ModP(e * h));
        }

        private static Point ScalarMul(Point p, BigInteger s) {
            Point r = Neutral;
            Point q = p;
            while (s > BigInteger.Zero) {
                if (!s.IsEven) {
                    r = Add(r, q);
                }
                q = Add(q, q);
                s >>= 1;
            }
            return r;
        }

        private static bool VerifyEd25519(byte[] pubKey, byte[] sig, byte[] msg) {
            if (pubKey.Length != 32 || sig.Length != 64) {
                return false;
            }
            Point a;
            Point r;
            if (!DecodePoint(pubKey, 0, out a)) {
                return false;
            }
            if (!DecodePoint(sig, 0, out r)) {
                return false;
            }
            BigInteger s = FromLittleEndianUnsigned(sig, 32, 32);
            if (s >= L) {
                return false;
            }

            byte[] hInput = new byte[64 + msg.Length];
            Buffer.BlockCopy(sig, 0, hInput, 0, 32);
            Buffer.BlockCopy(pubKey, 0, hInput, 32, 32);
            Buffer.BlockCopy(msg, 0, hInput, 64, msg.Length);

            byte[] hBytes;
            using (SHA512 sha = SHA512.Create()) {
                hBytes = sha.ComputeHash(hInput);
            }
            BigInteger k = FromLittleEndianUnsigned(hBytes, 0, 64) % L;

            Point lhs = ScalarMul(BasePoint, s);
            Point rhs = Add(r, ScalarMul(a, k));
            return ModP(lhs.X * rhs.Z - rhs.X * lhs.Z).IsZero
                && ModP(lhs.Y * rhs.Z - rhs.Y * lhs.Z).IsZero;
        }

        public static void Verify(byte[] message, string signatureText, string publicKeyText) {
            if (string.IsNullOrWhiteSpace(publicKeyText)) {
                throw new InvalidDataException("No release public key configured; refusing to install without signature verification.");
            }
            string pkLine = null;
            string[] pkLines = publicKeyText.Replace("\r\n", "\n").Split('\n');
            for (int i = 0; i < pkLines.Length; i++) {
                string line = pkLines[i].Trim();
                if (line.Length == 0 || line.StartsWith("untrusted comment:", StringComparison.Ordinal)) {
                    continue;
                }
                pkLine = line;
                break;
            }
            if (pkLine == null) {
                throw new InvalidDataException("Invalid release public key.");
            }

            byte[] pkBox;
            try {
                pkBox = Convert.FromBase64String(pkLine);
            } catch (FormatException) {
                throw new InvalidDataException("Invalid base64 in release public key.");
            }
            if (pkBox.Length != 42 || pkBox[0] != 0x45 || pkBox[1] != 0x64) {
                throw new InvalidDataException("Invalid minisign public key format.");
            }
            byte[] pubKey = new byte[32];
            Buffer.BlockCopy(pkBox, 10, pubKey, 0, 32);

            if (string.IsNullOrWhiteSpace(signatureText)) {
                throw new InvalidDataException("Invalid SHA256SUMS.txt.minisig: empty signature.");
            }
            string[] rawLines = signatureText.Replace("\r\n", "\n").Split('\n');
            int lineCount = rawLines.Length;
            while (lineCount > 0 && rawLines[lineCount - 1].Length == 0) {
                lineCount--;
            }
            if (lineCount != 4) {
                throw new InvalidDataException("Invalid SHA256SUMS.txt.minisig: expected 4 lines.");
            }
            string untrustedLine = rawLines[0].TrimEnd('\r');
            string sigLine = rawLines[1].Trim();
            string trustedLine = rawLines[2].TrimEnd('\r');
            string globalSigLine = rawLines[3].Trim();

            if (!untrustedLine.StartsWith("untrusted comment:", StringComparison.Ordinal)) {
                throw new InvalidDataException("Invalid SHA256SUMS.txt.minisig: missing untrusted comment.");
            }
            if (!(trustedLine.StartsWith("trusted comment: ", StringComparison.Ordinal)
                || trustedLine.StartsWith("trusted comment:\t", StringComparison.Ordinal))) {
                throw new InvalidDataException("Invalid SHA256SUMS.txt.minisig: missing trusted comment.");
            }

            byte[] sigBox;
            byte[] globalSig;
            try {
                sigBox = Convert.FromBase64String(sigLine);
                globalSig = Convert.FromBase64String(globalSigLine);
            } catch (FormatException) {
                throw new InvalidDataException("Invalid base64 in SHA256SUMS.txt.minisig.");
            }
            if (sigBox.Length != 74 || globalSig.Length != 64) {
                throw new InvalidDataException("Invalid signature length in SHA256SUMS.txt.minisig.");
            }
            if (sigBox[0] == 0x45 && sigBox[1] == 0x64) {
                throw new InvalidDataException("SHA256SUMS.txt.minisig uses a legacy non-prehashed signature; refusing to install.");
            }
            if (sigBox[0] != 0x45 || sigBox[1] != 0x44) {
                throw new InvalidDataException("Unsupported signature algorithm in SHA256SUMS.txt.minisig.");
            }
            for (int i = 0; i < 8; i++) {
                if (sigBox[2 + i] != pkBox[2 + i]) {
                    throw new InvalidDataException("SHA256SUMS.txt.minisig key ID does not match the release public key; refusing to install.");
                }
            }

            byte[] sigBytes = new byte[64];
            Buffer.BlockCopy(sigBox, 10, sigBytes, 0, 64);

            byte[] digest = Blake2b512(message);
            if (!VerifyEd25519(pubKey, sigBytes, digest)) {
                throw new InvalidDataException("SHA256SUMS.txt.minisig does not match SHA256SUMS.txt; refusing to install.");
            }

            byte[] commentBytes = Encoding.UTF8.GetBytes(trustedLine.Substring(17));
            byte[] globalMsg = new byte[64 + commentBytes.Length];
            Buffer.BlockCopy(sigBytes, 0, globalMsg, 0, 64);
            Buffer.BlockCopy(commentBytes, 0, globalMsg, 64, commentBytes.Length);
            if (!VerifyEd25519(pubKey, globalSig, globalMsg)) {
                throw new InvalidDataException("SHA256SUMS.txt.minisig trusted comment signature is invalid; refusing to install.");
            }
        }
    }
}
'@
}

function Get-Tag([string] $Value) {
    if ($Value.StartsWith('v')) { return $Value }
    return "v$Value"
}

function Get-ExpectedHash([string] $ChecksumsText, [string] $FileName) {
    foreach ($line in $ChecksumsText.Replace("`r`n", "`n").Split("`n")) {
        $parts = @($line.Trim() -split '\s+')
        if ($parts.Count -eq 2 -and $parts[0] -match '^[0-9a-fA-F]{64}$' -and $parts[1].TrimStart('*') -ceq $FileName) {
            return $parts[0].ToLowerInvariant()
        }
    }
    return $null
}

function Select-Release {
    $headers = @{ Accept = 'application/vnd.github+json'; 'X-GitHub-Api-Version' = '2022-11-28' }
    if ($Version) {
        return Invoke-RestMethod -Uri "https://api.github.com/repos/$Repo/releases/tags/$(Get-Tag $Version)" -Headers $headers -UseBasicParsing
    }
    # Assign first: Invoke-RestMethod writes a JSON array to the pipeline as a single object.
    $all = Invoke-RestMethod -Uri "https://api.github.com/repos/$Repo/releases?per_page=50" -Headers $headers -UseBasicParsing
    $releases = @($all | Where-Object { -not $_.draft })
    if (-not $Prerelease) { $releases = @($releases | Where-Object { -not $_.prerelease }) }
    if ($releases.Count -eq 0) {
        throw "No release of $Product was found in $Repo. Use -Prerelease to include prereleases."
    }
    return $releases[0]
}

# Where to get the setup program and the checksums of the chosen release.
function Resolve-ReleaseSources {
    if ($SourceDir) {
        if (-not (Test-Path -LiteralPath $SourceDir -PathType Container)) { throw "Source folder does not exist: $SourceDir" }
        $folder = (Resolve-Path -LiteralPath $SourceDir).ProviderPath
        if ($Version) {
            $setupName = "$AppId-$(Get-Tag $Version)-setup.exe"
        } else {
            $found = @(Get-ChildItem -LiteralPath $folder -Filter "$AppId-v*-setup.exe" -File)
            if ($found.Count -ne 1) { throw "Expected one $AppId-<tag>-setup.exe in $folder; pass -Version to pick one." }
            $setupName = $found[0].Name
        }
        $tag = $setupName.Substring($AppId.Length + 1, $setupName.Length - $AppId.Length - 1 - '-setup.exe'.Length)
        return [pscustomobject]@{
            IsLocal   = $true
            Tag       = $tag
            SetupName = $setupName
            Setup     = Join-Path $folder $setupName
            Sums      = Join-Path $folder $ChecksumsAsset
            Sig       = Join-Path $folder $ChecksumsSignatureAsset
        }
    }

    Write-Step 'Finding the release'
    $release = Select-Release
    $tag = $release.tag_name
    $setupName = "$AppId-$tag-setup.exe"
    $url = { param($name) ($release.assets | Where-Object { $_.name -ceq $name } | Select-Object -First 1).browser_download_url }
    $setup = & $url $setupName
    $sums = & $url $ChecksumsAsset
    if (-not $setup) { throw "Release $tag has no $setupName." }
    if (-not $sums) { throw "Release $tag has no $ChecksumsAsset; refusing to install an unverified download." }
    return [pscustomobject]@{
        IsLocal   = $false
        Tag       = $tag
        SetupName = $setupName
        Setup     = $setup
        Sums      = $sums
        Sig       = & $url $ChecksumsSignatureAsset
    }
}

function Copy-OrDownload([bool] $IsLocal, [string] $Source, [string] $Destination) {
    if ($IsLocal) {
        if (-not (Test-Path -LiteralPath $Source -PathType Leaf)) { throw "$Source does not exist." }
        Copy-Item -LiteralPath $Source -Destination $Destination -Force
    } else {
        Invoke-WebRequest -Uri $Source -OutFile $Destination -UseBasicParsing
    }
}

function Get-InstalledDir {
    $entry = Get-ItemProperty -Path $UninstallKey -ErrorAction SilentlyContinue
    if ($entry -and ($entry.PSObject.Properties.Name -contains 'InstallLocation')) { return $entry.InstallLocation }
    return $null
}

function Install-Clink {
    if (-not [Environment]::Is64BitOperatingSystem) { throw "$Product needs 64-bit Windows." }
    $trustedKey = $ReleasePublicKey
    if ($PublicKey) {
        Write-Host "Trusting the key passed with -PublicKey instead of the $Product release key." -ForegroundColor Yellow
        $trustedKey = $PublicKey
    }

    $sources = Resolve-ReleaseSources
    $tag = $sources.Tag
    $work = Join-Path ([IO.Path]::GetTempPath()) "$AppId-install-$PID-$([IO.Path]::GetRandomFileName())"
    New-Item -ItemType Directory -Path $work | Out-Null
    try {
        $sums = Join-Path $work $ChecksumsAsset
        $setup = Join-Path $work $sources.SetupName

        Write-Step "Fetching the checksums of $Product $tag"
        Copy-OrDownload $sources.IsLocal $sources.Sums $sums
        $sumsBytes = [IO.File]::ReadAllBytes($sums)
        if ($trustedKey) {
            $hasSignature = if ($sources.IsLocal) { Test-Path -LiteralPath $sources.Sig -PathType Leaf } else { [bool] $sources.Sig }
            if (-not $hasSignature) { throw "Release $tag has no $ChecksumsSignatureAsset; refusing to install an unsigned release." }
            $sig = Join-Path $work $ChecksumsSignatureAsset
            Copy-OrDownload $sources.IsLocal $sources.Sig $sig
            Write-Step 'Verifying the release signature'
            Initialize-MinisignVerifier
            [Clink.ReleaseVerifier.Minisign]::Verify($sumsBytes, [IO.File]::ReadAllText($sig, [Text.Encoding]::UTF8), $trustedKey)
        } else {
            Write-Host "    This installer has no release key yet; only the SHA-256 checksum is checked." -ForegroundColor Yellow
        }
        $expected = Get-ExpectedHash ([Text.Encoding]::UTF8.GetString($sumsBytes)) $sources.SetupName
        if (-not $expected) { throw "$ChecksumsAsset has no entry for $($sources.SetupName)." }

        Write-Step "Fetching $Product $tag"
        Copy-OrDownload $sources.IsLocal $sources.Setup $setup
        Write-Step 'Verifying the SHA-256 checksum'
        $actual = (Get-FileHash -LiteralPath $setup -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($actual -ne $expected) { throw "Checksum mismatch for $($sources.SetupName): expected $expected, got $actual." }

        $arguments = @('/S')
        if ($Autostart) { $arguments += '/AUTOSTART' }
        if ($NoLaunch) { $arguments += '/NOLAUNCH' }
        # NSIS reads /D= raw, without quotes, and only as the last argument.
        if ($InstallDir) { $arguments += "/D=$([IO.Path]::GetFullPath($InstallDir))" }
        Write-Step 'Installing'
        # Not -Wait: PowerShell 7 would also wait for clink, which setup leaves running.
        $process = Start-Process -FilePath $setup -ArgumentList $arguments -PassThru
        $process.WaitForExit()
        if ($process.ExitCode -ne 0) { throw "Setup failed with exit code $($process.ExitCode)." }
    } finally {
        Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
    }

    $dir = Get-InstalledDir
    if (-not $dir) { throw 'Setup finished but did not register the installation.' }
    $exe = Join-Path $dir 'clink.exe'
    Write-Host ''
    Write-Host "$Product $tag is installed in $dir" -ForegroundColor Green
    if (-not $NoLaunch) { Write-Host 'It is running in the system tray; click its icon to open the settings.' }
    Write-Host ''
    Write-Host 'Connect your AI apps (Settings > Integrations shows the same):'
    Write-Host "    Claude Code:  claude mcp add --scope user clink -- `"$exe`" mcp"
    Write-Host "    Codex:        codex mcp add clink -- `"$exe`" mcp"
    Write-Host "    Others:       command `"$exe`", argument `"mcp`""
}

function Uninstall-Clink {
    $dir = Get-InstalledDir
    $uninstaller = if ($dir) { Join-Path $dir 'uninstall.exe' }
    if (-not $uninstaller -or -not (Test-Path -LiteralPath $uninstaller)) {
        Write-Host "$Product is not installed."
        return
    }
    Write-Step "Removing $Product from $dir"
    # _?= makes the uninstaller run in place and wait, instead of copying itself to TEMP.
    $process = Start-Process -FilePath $uninstaller -ArgumentList '/S', "_?=$dir" -PassThru
    $process.WaitForExit()
    if ($process.ExitCode -ne 0) { throw "The uninstaller failed with exit code $($process.ExitCode)." }
    # Running in place, it cannot delete itself.
    Remove-Item -LiteralPath $uninstaller -Force -ErrorAction SilentlyContinue
    if (-not (Get-ChildItem -LiteralPath $dir -Force -ErrorAction SilentlyContinue)) {
        Remove-Item -LiteralPath $dir -Force -ErrorAction SilentlyContinue
    }
    Write-Host ''
    Write-Host "$Product was removed. Your settings in $(Join-Path $env:APPDATA $AppId) were kept." -ForegroundColor Green
    Write-Host 'Remove it from your AI apps too, for example: claude mcp remove --scope user clink'
}

# Windows PowerShell 5.1 may default to TLS 1.0, which GitHub rejects.
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

if ($Uninstall) {
    Uninstall-Clink
} else {
    Install-Clink
}
}
