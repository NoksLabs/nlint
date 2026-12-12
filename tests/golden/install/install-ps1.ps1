# End-to-end test for install.ps1 and the `nlint upgrade` binary swap, run by CI on Windows.
#
#   pwsh -NoProfile -File tests/golden/install/install-ps1.ps1 BINARY
#
# Builds fake releases from BINARY (an nlint build for this machine) in a temporary directory,
# serves them with Python's http.server on a free loopback port, and runs install.ps1 and
# `nlint upgrade` against them through NLINT_DOWNLOAD_BASE: a good release, a corrupted binary,
# bad settings, then an upgrade over a different binary. On Windows the upgrade must move the
# running nlint.exe aside to nlint.exe.old. Each check prints `ok` or `FAILED`; the exit code is
# the number of failures. It also runs under pwsh on macOS and Linux, minus the Windows-only checks.
# Needs pwsh and Python 3 (`python` on Windows, `python3` elsewhere).

param([Parameter(Mandatory = $true)][string]$Binary)

$ErrorActionPreference = 'Stop'
$here = $PSScriptRoot
$root = (Resolve-Path (Join-Path $here '../../..')).Path
$installer = Join-Path $root 'install.ps1'
$bin = (Resolve-Path $Binary).Path
$onWindows = $env:OS -eq 'Windows_NT'
$exe = if ($onWindows) { '.exe' } else { '' }

# The assets: install.ps1 always asks for the Windows build; `nlint upgrade` asks for this machine's.
$assets = @('nlint-x86_64-pc-windows-msvc.exe')
if (-not $onWindows) {
    $os = if ($IsMacOS) { 'apple-darwin' } else { 'unknown-linux-musl' }
    $arch = if ([Runtime.InteropServices.RuntimeInformation]::OSArchitecture -eq 'Arm64') { 'aarch64' } else { 'x86_64' }
    $assets += "nlint-$arch-$os"
}

$work = Join-Path ([IO.Path]::GetTempPath()) ("nlint-install-ps1-" + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $work | Out-Null
$failures = 0
$server = $null

function Check([string]$Name, [bool]$Ok, [string]$Detail = '') {
    if ($Ok) {
        Write-Host "ok      $Name"
    } else {
        Write-Host "FAILED  $Name"
        if ($Detail) { Write-Host ($Detail -split "`n" | ForEach-Object { "        $_" } | Out-String) }
        $script:failures++
    }
}

# Runs install.ps1 in a child pwsh with the given environment; returns @{ Code; Output }.
function Invoke-Installer([hashtable]$Env, [string[]]$Arguments = @()) {
    $names = @('NLINT_VERSION', 'NLINT_INSTALL_DIR', 'NLINT_DOWNLOAD_BASE', 'GH_TOKEN', 'GITHUB_TOKEN')
    $saved = @{}
    foreach ($n in $names + @($Env.Keys)) { $saved[$n] = [Environment]::GetEnvironmentVariable($n) }
    try {
        foreach ($n in $names) { [Environment]::SetEnvironmentVariable($n, $null) }
        # Never touch the user PATH of the machine running the test.
        [Environment]::SetEnvironmentVariable('NLINT_NO_MODIFY_PATH', '1')
        foreach ($n in $Env.Keys) { [Environment]::SetEnvironmentVariable($n, $Env[$n]) }
        $out = & pwsh -NoProfile -NonInteractive -File $installer @Arguments 2>&1 | Out-String
        return @{ Code = $LASTEXITCODE; Output = $out }
    } finally {
        foreach ($n in $saved.Keys) { [Environment]::SetEnvironmentVariable($n, $saved[$n]) }
    }
}

# Runs nlint upgrade from $Exe with NLINT_DOWNLOAD_BASE=$Base; returns @{ Code; Output }.
function Invoke-Upgrade([string]$Exe, [string]$Base, [string[]]$Arguments = @()) {
    $saved = $env:NLINT_DOWNLOAD_BASE
    try {
        $env:NLINT_DOWNLOAD_BASE = $Base
        $out = & $Exe upgrade @Arguments 2>&1 | Out-String
        return @{ Code = $LASTEXITCODE; Output = $out }
    } finally {
        $env:NLINT_DOWNLOAD_BASE = $saved
    }
}

function Get-Sha256([string]$Path) { (Get-FileHash -Algorithm SHA256 -LiteralPath $Path).Hash.ToLowerInvariant() }

try {
    # Releases: good, and bad (binary corrupted after hashing).
    $srv = Join-Path $work 'srv'
    foreach ($rel in 'good', 'bad') { New-Item -ItemType Directory -Path (Join-Path $srv $rel) | Out-Null }
    $sums = foreach ($a in $assets) {
        Copy-Item -LiteralPath $bin -Destination (Join-Path $srv "good/$a")
        "$(Get-Sha256 (Join-Path $srv "good/$a"))  $a"
    }
    Set-Content -LiteralPath (Join-Path $srv 'good/SHA256SUMS') -Value $sums
    Copy-Item -LiteralPath (Join-Path $srv 'good/SHA256SUMS') -Destination (Join-Path $srv 'bad/SHA256SUMS')
    foreach ($a in $assets) {
        Copy-Item -LiteralPath $bin -Destination (Join-Path $srv "bad/$a")
        Add-Content -LiteralPath (Join-Path $srv "bad/$a") -Value 'corrupted' -NoNewline
    }

    # A free loopback port, then the server.
    $listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
    $listener.Start()
    $port = $listener.LocalEndpoint.Port
    $listener.Stop()
    $python = if ($onWindows) { 'python' } else { 'python3' }
    $server = Start-Process -FilePath $python -PassThru -NoNewWindow `
        -ArgumentList @('-I', '-m', 'http.server', "$port", '--bind', '127.0.0.1', '--directory', $srv) `
        -RedirectStandardOutput (Join-Path $work 'server.out') -RedirectStandardError (Join-Path $work 'server.err')
    $base = "http://127.0.0.1:$port"
    $up = $false
    for ($i = 0; $i -lt 300 -and -not $up; $i++) {
        try {
            Invoke-WebRequest -UseBasicParsing -TimeoutSec 2 -Uri "$base/good/SHA256SUMS" | Out-Null
            $up = $true
        } catch { Start-Sleep -Milliseconds 200 }
    }
    if (-not $up) { throw "the HTTP server did not start on port $port" }

    # install.ps1
    $dirA = Join-Path $work 'a'
    $r = Invoke-Installer @{ NLINT_DOWNLOAD_BASE = "$base/good"; NLINT_INSTALL_DIR = $dirA }
    $installed = Join-Path $dirA 'nlint.exe'
    Check 'install latest' ($r.Code -eq 0 -and (Test-Path -LiteralPath $installed)) $r.Output
    Check 'installed binary is the release asset' ((Get-Sha256 $installed) -eq (Get-Sha256 $bin))
    $version = & $installed --version
    Check 'installed --version' ($LASTEXITCODE -eq 0 -and $version -match '^nlint ') "$version"

    $r = Invoke-Installer @{ NLINT_DOWNLOAD_BASE = "$base/good/"; NLINT_INSTALL_DIR = $dirA } @('-Version', 'v1.2.3')
    Check 'reinstall over an existing nlint.exe' ($r.Code -eq 0 -and -not (Test-Path -LiteralPath "$installed.old")) $r.Output

    $dirB = Join-Path $work 'b'
    $r = Invoke-Installer @{ NLINT_DOWNLOAD_BASE = "$base/bad"; NLINT_INSTALL_DIR = $dirB }
    Check 'corrupted binary is refused' ($r.Code -ne 0 -and $r.Output -match 'checksum mismatch' -and
        -not (Test-Path -LiteralPath (Join-Path $dirB 'nlint.exe'))) $r.Output

    $r = Invoke-Installer @{ NLINT_DOWNLOAD_BASE = "http://127.0.0.1:$port@example.com/good"; NLINT_INSTALL_DIR = $dirB }
    Check 'http with user info is refused' ($r.Code -ne 0 -and $r.Output -match 'must be an https URL') $r.Output

    $r = Invoke-Installer @{ NLINT_DOWNLOAD_BASE = 'http://example.com/nlint'; NLINT_INSTALL_DIR = $dirB }
    Check 'plain http off loopback is refused' ($r.Code -ne 0 -and $r.Output -match 'must be an https URL') $r.Output

    foreach ($v in 'next', 'v0/../x', '0.2') {
        $r = Invoke-Installer @{ NLINT_DOWNLOAD_BASE = "$base/good"; NLINT_INSTALL_DIR = $dirB } @('-Version', $v)
        Check "bad version $v is refused" ($r.Code -ne 0 -and $r.Output -match 'invalid version') $r.Output
    }

    # nlint upgrade on a copy that differs from the release, so it must swap the running binary.
    $dirU = Join-Path $work 'u'
    New-Item -ItemType Directory -Path $dirU | Out-Null
    $u = Join-Path $dirU "nlint$exe"
    Copy-Item -LiteralPath $bin -Destination $u
    if (-not $onWindows) { chmod 755 $u }
    Add-Content -LiteralPath $u -Value 'stale' -NoNewline

    $r = Invoke-Upgrade $u "$base/bad" @('--version', '1.2.3')
    Check 'upgrade refuses a corrupted binary' ($r.Code -ne 0 -and $r.Output -match 'checksum mismatch') $r.Output

    $r = Invoke-Upgrade $u "$base/good" @('--version', 'v1.2.3')
    Check 'upgrade replaces the running binary' ($r.Code -eq 0 -and $r.Output -match 'upgraded nlint') $r.Output
    Check 'upgraded binary is the release asset' ((Get-Sha256 $u) -eq (Get-Sha256 $bin))
    if ($onWindows) {
        Check 'the old binary was moved aside to nlint.exe.old' (Test-Path -LiteralPath "$u.old")
    }
    $leftovers = @(Get-ChildItem -LiteralPath $dirU -Force -Filter '.nlint-new-*')
    Check 'no staged file is left behind' ($leftovers.Count -eq 0) ($leftovers -join "`n")

    $r = Invoke-Upgrade $u "$base/good"
    Check 'upgrade when already current' ($r.Code -eq 0 -and $r.Output -match 'already up to date') $r.Output

    $r = Invoke-Upgrade $u "http://127.0.0.1:$port@example.com/good"
    Check 'upgrade refuses http with user info' ($r.Code -ne 0 -and $r.Output -match 'must be an https URL') $r.Output
} finally {
    if ($server -and -not $server.HasExited) { Stop-Process -Id $server.Id -Force -ErrorAction SilentlyContinue }
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}

if ($failures -eq 0) { Write-Host 'install-ps1: passed' } else { Write-Host "install-ps1: $failures FAILED" }
exit $failures
