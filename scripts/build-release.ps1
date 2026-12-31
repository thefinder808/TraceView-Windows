# Builds traceview.exe and its launcher, tracevieww.exe, for x64 and ARM64,
# puts each launcher inside its traceview.exe, then packages each
# traceview.exe in a zip with its licenses, and also on its own, as
# TraceView-<version>-<arch>.exe, which is what auto-updates download, plus
# SHA256SUMS.txt for all of them, all in dist\. With no switches it does all
# three, unsigned, for trying a release build locally:
#
#   pwsh -File scripts/build-release.ps1
#
# The launcher goes inside traceview.exe, as resource data, so that
# traceview.exe stays the one file to copy: installing writes the launcher
# out beside the installed copy. It has to be signed before it goes in, and
# traceview.exe after, so the release workflow takes four steps: it builds
# with -BuildOnly in a job that has no access to signing, then in another job
# signs the launchers, puts them in with -EmbedOnly -RequireSigned, signs each
# traceview.exe, and packages with -PackageOnly -RequireSigned. -Tag makes
# sure a tag like v0.9.0 matches the version in Cargo.toml, and that
# CHANGELOG.md has a "## 0.9.0" section. Packaging then writes that section to
# dist\release-notes.md, as the release's notes.
param(
    [switch]$BuildOnly,
    [switch]$EmbedOnly,
    [switch]$PackageOnly,
    [switch]$RequireSigned,
    [string]$Tag
)

$ErrorActionPreference = 'Stop'
if (@($BuildOnly, $EmbedOnly, $PackageOnly).Where({ $_ }).Count -gt 1) {
    throw 'Give only one of -BuildOnly, -EmbedOnly and -PackageOnly'
}
$root = Split-Path $PSScriptRoot -Parent
$dist = Join-Path $root 'dist'
$targets = [ordered]@{ x64 = 'x86_64-pc-windows-msvc'; arm64 = 'aarch64-pc-windows-msvc' }

$version = (Select-String -Path (Join-Path $root 'Cargo.toml') -Pattern '^version = "([^"]+)"').Matches[0].Groups[1].Value
if ($Tag) {
    if ($Tag -notmatch '^v\d+\.\d+\.\d+$') { throw "A release tag looks like v1.2.3, not '$Tag'" }
    if ($Tag -ne "v$version") { throw "The tag is $Tag, but Cargo.toml says $version" }

    # The release's notes: everything from "## <version>" to the next "## ".
    # Checked before building, so a release can't get as far as signing
    # without them.
    $notes = $null
    $inSection = $false
    foreach ($line in Get-Content (Join-Path $root 'CHANGELOG.md') -Encoding utf8) {
        if ($line -match '^## ') {
            if ($inSection) { break }
            $inSection = $line -match "^## $([regex]::Escape($version))(\s|$)"
            if ($inSection) { $notes = [Collections.Generic.List[string]]::new() }
        } elseif ($inSection) {
            $notes.Add($line)
        }
    }
    if (-not $notes -or -not ($notes -join '').Trim()) {
        throw "CHANGELOG.md needs a '## $version' section, which becomes the release's notes"
    }
}

if (-not $EmbedOnly -and -not $PackageOnly) {
    if (Test-Path $dist) { Remove-Item $dist -Recurse -Force }
    foreach ($arch in $targets.Keys) {
        "Building $version for $arch"
        cargo build --release --locked -p traceview -p tracevieww --target $targets[$arch]
        if ($LASTEXITCODE -ne 0) { throw "The $arch build failed" }
        $folder = New-Item -ItemType Directory -Force (Join-Path $dist $arch)
        foreach ($name in 'traceview.exe', 'tracevieww.exe') {
            Copy-Item (Join-Path $root "target\$($targets[$arch])\release\$name") $folder
        }
    }
}
if ($BuildOnly) { return }

# signtool is the check Windows itself makes. It isn't on the PATH, so take
# the newest one in the Windows SDK, if there is one.
$signtool = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\signtool.exe" -ErrorAction SilentlyContinue |
    Sort-Object FullName | Select-Object -Last 1

# Whether an EXE is signed and timestamped, with a signature signtool accepts
# too. With -RequireSigned anything less stops the script.
function Test-Signed($exe, $what) {
    $signature = Get-AuthenticodeSignature $exe
    if ($signature.Status -eq 'Valid' -and $signature.TimeStamperCertificate) {
        Write-Host "$what is signed by $($signature.SignerCertificate.Subject)"
        if ($signtool) {
            & $signtool.FullName verify /pa /q $exe
            if ($LASTEXITCODE -ne 0) { throw "signtool rejects the signature on $exe" }
        }
        return $true
    }
    if ($RequireSigned) {
        # Only the status: Windows' message for it is about running scripts.
        $state = if ($signature.Status -eq 'Valid') { 'signed but not timestamped' } else { $signature.Status }
        throw "$exe isn't signed and timestamped ($state)"
    }
    Write-Warning "$what is NOT signed. Don't share this build."
    return $false
}

# Windows' own way to change an EXE's resources, and to read them from an EXE
# that's only mapped, never run.
Add-Type -Namespace TraceView -Name Resources -MemberDefinition @'
[DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
public static extern IntPtr BeginUpdateResourceW(string fileName, bool deleteExisting);
[DllImport("kernel32.dll", SetLastError = true)]
public static extern bool UpdateResourceW(IntPtr update, IntPtr type, IntPtr name, ushort language, byte[] data, uint size);
[DllImport("kernel32.dll", SetLastError = true)]
public static extern bool EndUpdateResourceW(IntPtr update, bool discard);
[DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
public static extern IntPtr LoadLibraryExW(string fileName, IntPtr file, uint flags);
[DllImport("kernel32.dll", SetLastError = true)]
public static extern IntPtr FindResourceW(IntPtr module, IntPtr name, IntPtr type);
[DllImport("kernel32.dll", SetLastError = true)]
public static extern uint SizeofResource(IntPtr module, IntPtr resource);
[DllImport("kernel32.dll", SetLastError = true)]
public static extern IntPtr LoadResource(IntPtr module, IntPtr resource);
[DllImport("kernel32.dll")]
public static extern IntPtr LockResource(IntPtr data);
[DllImport("kernel32.dll", SetLastError = true)]
public static extern bool FreeLibrary(IntPtr module);
'@
# Where the launcher goes in traceview.exe: resource data (RT_RCDATA), number
# 1. The app reads it from there, as LAUNCHER_RESOURCE in
# crates\tv-platform\src\launch.rs, so the two have to agree.
$rcdata = [IntPtr]10
$launcherResource = [IntPtr]1
$english = 0x0409

function Add-Launcher($exe, $launcher) {
    $bytes = [IO.File]::ReadAllBytes($launcher)
    $failed = { param($step) throw "$step failed for ${exe}: Windows error $([Runtime.InteropServices.Marshal]::GetLastWin32Error())" }
    $update = [TraceView.Resources]::BeginUpdateResourceW($exe, $false)
    if ($update -eq [IntPtr]::Zero) { & $failed 'BeginUpdateResource' }
    if (-not [TraceView.Resources]::UpdateResourceW($update, $rcdata, $launcherResource, $english, $bytes, $bytes.Length)) {
        [void][TraceView.Resources]::EndUpdateResourceW($update, $true)
        & $failed 'UpdateResource'
    }
    if (-not [TraceView.Resources]::EndUpdateResourceW($update, $false)) { & $failed 'EndUpdateResource' }
}

# The launcher inside an EXE, as bytes, or nothing if it has none.
function Get-Launcher($exe) {
    # LOAD_LIBRARY_AS_DATAFILE and LOAD_LIBRARY_AS_IMAGE_RESOURCE.
    $module = [TraceView.Resources]::LoadLibraryExW($exe, [IntPtr]::Zero, 0x22)
    if ($module -eq [IntPtr]::Zero) { throw "Couldn't read ${exe}: Windows error $([Runtime.InteropServices.Marshal]::GetLastWin32Error())" }
    try {
        $found = [TraceView.Resources]::FindResourceW($module, $launcherResource, $rcdata)
        if ($found -eq [IntPtr]::Zero) { return $null }
        $bytes = New-Object byte[] ([TraceView.Resources]::SizeofResource($module, $found))
        $data = [TraceView.Resources]::LockResource([TraceView.Resources]::LoadResource($module, $found))
        [Runtime.InteropServices.Marshal]::Copy($data, $bytes, 0, $bytes.Length)
        return , $bytes
    } finally {
        [void][TraceView.Resources]::FreeLibrary($module)
    }
}

function Test-SameBytes([byte[]]$first, [byte[]]$second) {
    $null -ne $first -and $null -ne $second -and [Linq.Enumerable]::SequenceEqual($first, $second)
}

if (-not $PackageOnly) {
    foreach ($arch in $targets.Keys) {
        $exe = Join-Path $dist "$arch\traceview.exe"
        $launcher = Join-Path $dist "$arch\tracevieww.exe"
        foreach ($file in $exe, $launcher) {
            if (-not (Test-Path $file)) { throw "There's no $file. Build first." }
        }
        # Changing a signed EXE breaks its signature, so the launcher goes in first.
        if ((Get-AuthenticodeSignature $exe).Status -ne 'NotSigned') {
            throw "$exe is already signed, so the launcher can't go in it now"
        }
        [void](Test-Signed $launcher "$arch's launcher")
        Add-Launcher $exe $launcher
        if (-not (Test-SameBytes (Get-Launcher $exe) ([IO.File]::ReadAllBytes($launcher)))) {
            throw "The launcher read back from $exe isn't the one put in"
        }
        "Put $arch's launcher inside its traceview.exe"
    }
}
if ($EmbedOnly) { return }

$sums = [Collections.Generic.List[string]]::new()
foreach ($arch in $targets.Keys) {
    $exe = Join-Path $dist "$arch\traceview.exe"
    $launcher = Join-Path $dist "$arch\tracevieww.exe"
    foreach ($file in $exe, $launcher) {
        if (-not (Test-Path $file)) { throw "There's no $file to package. Build first." }
    }
    [void](Test-Signed $exe $arch)
    # The launcher inside is the one beside it, so checking that file's
    # signature checks the one that gets installed.
    if (-not (Test-SameBytes (Get-Launcher $exe) ([IO.File]::ReadAllBytes($launcher)))) {
        throw "$exe doesn't have $launcher inside it. Run this script with -EmbedOnly before signing it."
    }
    [void](Test-Signed $launcher "$arch's launcher")

    $name = "TraceView-$version-$arch"
    $folder = New-Item -ItemType Directory -Force (Join-Path $dist $name)
    Copy-Item $exe, (Join-Path $root 'LICENSE'), (Join-Path $root 'THIRD-PARTY-NOTICES.txt') $folder
    $zip = Join-Path $dist "$name.zip"
    Remove-Item $zip -ErrorAction SilentlyContinue
    Compress-Archive -Path (Join-Path $folder '*') -DestinationPath $zip
    Remove-Item $folder -Recurse -Force
    $sums.Add(('{0}  {1}' -f (Get-FileHash $zip -Algorithm SHA256).Hash.ToLowerInvariant(), (Split-Path $zip -Leaf)))
    # The EXE on its own, for auto-updates, which then never unpack a zip.
    $single = Join-Path $dist "$name.exe"
    Copy-Item $exe $single -Force
    $sums.Add(('{0}  {1}' -f (Get-FileHash $single -Algorithm SHA256).Hash.ToLowerInvariant(), (Split-Path $single -Leaf)))
}
# The format sha256sum -c reads.
[IO.File]::WriteAllText((Join-Path $dist 'SHA256SUMS.txt'), ($sums -join "`n") + "`n")
"Wrote $((Get-ChildItem $dist -File | Where-Object Extension -in '.zip', '.exe').Name -join ', ') and SHA256SUMS.txt in $dist"
if ($notes) {
    [IO.File]::WriteAllText((Join-Path $dist 'release-notes.md'), ($notes -join "`n").Trim() + "`n")
    "Wrote release-notes.md from CHANGELOG.md's $version section"
}
