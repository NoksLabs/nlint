# nlint installer for Windows.
#
#   irm https://github.com/NoksLabs/nlint/releases/latest/download/install.ps1 | iex
#   $env:NLINT_VERSION = 'v0.2.0'; irm ... | iex          # a specific version
#   .\install.ps1 -Version v0.2.0
#
# Environment:
#   NLINT_VERSION          version to install (`v0.2.0`, `0.2.0` or `latest`); -Version wins over it
#   NLINT_INSTALL_DIR      install directory (default: %LOCALAPPDATA%\nlint\bin)
#   NLINT_DOWNLOAD_BASE    base URL of a directory holding the release assets (for mirrors and tests)
#   NLINT_NO_MODIFY_PATH   set to 1 to leave the user PATH alone
#   GH_TOKEN               GitHub token, used when the repository is private and `gh` is not logged in
#
# Downloads come from, in order: NLINT_DOWNLOAD_BASE; `gh release download` when gh is installed and
# logged in; the GitHub API with GH_TOKEN (or GITHUB_TOKEN); the public release URLs. The binary is
# checked against SHA256SUMS with Get-FileHash and never installed on a mismatch. The install
# directory is added to the user PATH (HKCU\Environment), keeping unexpanded %VARS% intact.
#
# Errors are thrown, never `exit`, so a failure under `iex` does not close the caller's shell.

param([string]$Version = $env:NLINT_VERSION)

function Install-Nlint {
    param([string]$Version)

    $ErrorActionPreference = 'Stop'
    # Invoke-WebRequest is many times slower with the progress bar on Windows PowerShell 5.1.
    $ProgressPreference = 'SilentlyContinue'
    # Windows PowerShell 5.1 may default to TLS 1.0; GitHub needs 1.2.
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

    $repo = 'NoksLabs/nlint'
    $target = 'x86_64-pc-windows-msvc'
    $asset = "nlint-$target.exe"

    $runningOnWindows = $env:OS -eq 'Windows_NT'
    if ($runningOnWindows -and $env:PROCESSOR_ARCHITECTURE -eq 'ARM64') {
        Write-Host 'nlint-install: Windows on Arm runs the x86_64 build under emulation'
    }

    # The tag (v0.2.0) or 'latest'. The pattern is the one install.sh and `nlint upgrade` use, so
    # nothing but a version reaches the URL path (\z: `$` would also match before a final newline).
    $tag = $Version
    if ([string]::IsNullOrWhiteSpace($tag) -or $tag -eq 'latest') { $tag = 'latest' }
    elseif ($tag -cmatch '^v?[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?\z') { $tag = 'v' + $tag.TrimStart('v') }
    else { throw "nlint-install: invalid version: $tag (expected latest, v0.2.0 or 0.2.0)" }

    # Seconds a download may take; curl.exe also gets 30 s to connect.
    $timeout = 600

    $token = if ($env:GH_TOKEN) { $env:GH_TOKEN } else { $env:GITHUB_TOKEN }
    $base = $env:NLINT_DOWNLOAD_BASE
    if ($base) {
        $base = $base.TrimEnd('/')
        # Plain http only when the whole authority (up to `/`, `?` or `#`) is a loopback host with an
        # optional port, so `http://127.0.0.1:80@example.org/` is refused.
        if (-not ($base -cmatch '^https://' -or $base -cmatch '^http://(127\.0\.0\.1|localhost|\[::1\])(:[0-9]+)?([/?#]|\z)')) {
            throw "nlint-install: NLINT_DOWNLOAD_BASE must be an https URL (or http on loopback): $base"
        }
        $source = 'base'
    } elseif ((Get-Command gh -ErrorAction SilentlyContinue) -and (& { gh auth status *> $null; $LASTEXITCODE -eq 0 })) {
        $source = 'gh'
    } elseif ($token) {
        if ($token -match '[\x00-\x1f\x7f]') { throw 'nlint-install: GH_TOKEN contains a control character' }
        $source = 'api'
    } else {
        $source = 'public'
    }

    $installDir = $env:NLINT_INSTALL_DIR
    if (-not $installDir) {
        if (-not $env:LOCALAPPDATA) { throw 'nlint-install: LOCALAPPDATA is not set; set NLINT_INSTALL_DIR' }
        $installDir = Join-Path $env:LOCALAPPDATA 'nlint\bin'
    }

    $tmp = Join-Path ([IO.Path]::GetTempPath()) ("nlint-install-" + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $tmp | Out-Null
    try {
        Write-Host "nlint-install: installing $asset ($tag) from $source"
        $state = @{ release = $null }
        $get = {
            param([string]$Name, [string]$Dest)
            switch ($source) {
                'base' { Invoke-WebRequest -UseBasicParsing -TimeoutSec $timeout -Uri "$base/$Name" -OutFile $Dest }
                'gh' {
                    $ghArgs = @('release', 'download')
                    if ($tag -ne 'latest') { $ghArgs += $tag }
                    $ghArgs += @('--repo', $repo, '--pattern', $Name, '--output', $Dest, '--clobber')
                    & gh @ghArgs
                    if ($LASTEXITCODE -ne 0) { throw "gh release download failed for $Name ($tag)" }
                }
                'api' {
                    if (-not $state.release) {
                        $rel = if ($tag -eq 'latest') { "https://api.github.com/repos/$repo/releases/latest" }
                               else { "https://api.github.com/repos/$repo/releases/tags/$tag" }
                        $state.release = Invoke-RestMethod -TimeoutSec $timeout -Uri $rel -Headers @{
                            Authorization = "Bearer $token"; Accept = 'application/vnd.github+json'
                        }
                    }
                    $url = ($state.release.assets | Where-Object { $_.name -eq $Name } | Select-Object -First 1).url
                    if (-not $url) { throw "release $tag has no asset named $Name" }
                    # The asset URL redirects to a storage host that rejects the token, so prefer curl.exe
                    # (Windows 10 1803+), which drops the Authorization header on that redirect.
                    # The token goes through a curl config on stdin, with `\` and `"` escaped.
                    if (Get-Command curl.exe -ErrorAction SilentlyContinue) {
                        $quoted = $token.Replace('\', '\\').Replace('"', '\"')
                        "header = `"Authorization: Bearer $quoted`"" |
                            curl.exe --proto '=https' --tlsv1.2 -fsSL --connect-timeout 30 --max-time $timeout --config - -H 'Accept: application/octet-stream' -o $Dest $url
                        if ($LASTEXITCODE -ne 0) { throw "curl.exe failed for $Name" }
                    } else {
                        Invoke-WebRequest -UseBasicParsing -TimeoutSec $timeout -Uri $url -OutFile $Dest -Headers @{
                            Authorization = "Bearer $token"; Accept = 'application/octet-stream'
                        }
                    }
                }
                'public' {
                    $url = if ($tag -eq 'latest') { "https://github.com/$repo/releases/latest/download/$Name" }
                           else { "https://github.com/$repo/releases/download/$tag/$Name" }
                    Invoke-WebRequest -UseBasicParsing -TimeoutSec $timeout -Uri $url -OutFile $Dest
                }
            }
        }

        $sumsPath = Join-Path $tmp 'SHA256SUMS'
        $binPath = Join-Path $tmp $asset
        try {
            & $get 'SHA256SUMS' $sumsPath
            & $get $asset $binPath
        } catch {
            $hint = if ($source -eq 'public') { ' If the repository is private, run `gh auth login` or set GH_TOKEN and try again.' } else { '' }
            throw "nlint-install: download failed: $($_.Exception.Message)$hint"
        }

        $expected = $null
        foreach ($line in Get-Content -LiteralPath $sumsPath) {
            $parts = -split $line
            if ($parts.Count -ge 2 -and $parts[1].TrimStart('*') -eq $asset) { $expected = $parts[0].ToLowerInvariant(); break }
        }
        if (-not $expected) { throw "nlint-install: SHA256SUMS has no entry for $asset" }
        $actual = (Get-FileHash -Algorithm SHA256 -LiteralPath $binPath).Hash.ToLowerInvariant()
        if ($expected -ne $actual) {
            throw "nlint-install: checksum mismatch for ${asset}: expected $expected, got $actual; nothing was installed"
        }
        Write-Host "nlint-install: checksum ok ($actual)"

        New-Item -ItemType Directory -Force -Path $installDir | Out-Null
        $exe = Join-Path $installDir 'nlint.exe'
        $old = "$exe.old"
        $staged = Join-Path $installDir ".nlint-new-$PID.exe"
        Copy-Item -LiteralPath $binPath -Destination $staged -Force
        # Only for running this script under pwsh elsewhere (used to test it on macOS and Linux).
        if (-not $runningOnWindows) { chmod 755 $staged }
        # Check that the new binary runs before it replaces anything.
        $installed = $null
        try { $installed = & $staged --version } catch { }
        if ($LASTEXITCODE -ne 0 -or -not $installed) {
            Remove-Item -LiteralPath $staged -Force -ErrorAction SilentlyContinue
            throw "nlint-install: the downloaded $asset does not run on this machine; nothing was installed"
        }
        # A running nlint.exe cannot be overwritten but can be renamed, so move it aside first.
        if (Test-Path -LiteralPath $old) { Remove-Item -LiteralPath $old -Force -ErrorAction SilentlyContinue }
        if (Test-Path -LiteralPath $exe) { Move-Item -LiteralPath $exe -Destination $old -Force }
        try {
            Move-Item -LiteralPath $staged -Destination $exe -Force
        } catch {
            if (Test-Path -LiteralPath $old) { Move-Item -LiteralPath $old -Destination $exe -Force }
            throw
        }
        Remove-Item -LiteralPath $old -Force -ErrorAction SilentlyContinue

        Write-Host "nlint-install: installed $installed to $exe"

        if (-not $runningOnWindows) {
            Write-Host "nlint-install: not on Windows; add $installDir to PATH yourself"
        } elseif ($env:NLINT_NO_MODIFY_PATH -eq '1') {
            Write-Host "nlint-install: NLINT_NO_MODIFY_PATH is set; add $installDir to PATH yourself"
        } else {
            Add-UserPath $installDir
        }
    } finally {
        Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
    }
}

# Adds $Dir to the user PATH in HKCU\Environment. The value is read without expanding %VARS% and
# written back with its original kind, unlike [Environment]::SetEnvironmentVariable (the approach of
# bun's and pixi's installers).
function Add-UserPath {
    param([string]$Dir)
    $key = (Get-Item -Path 'HKCU:').OpenSubKey('Environment', $true)
    try {
        $current = $key.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
        $entries = @($current -split ';' | Where-Object { $_ -ne '' })
        $norm = $Dir.TrimEnd('\')
        if ($entries | Where-Object { $_.TrimEnd('\') -ieq $norm }) {
            Write-Host "nlint-install: $Dir is already on the user PATH"
        } else {
            $kind = if ($current -and $key.GetValueNames() -contains 'Path') { $key.GetValueKind('Path') }
                    else { [Microsoft.Win32.RegistryValueKind]::ExpandString }
            $key.SetValue('Path', (@($Dir) + $entries) -join ';', $kind)
            # Setting any user variable broadcasts WM_SETTINGCHANGE, so new shells see the new PATH.
            [Environment]::SetEnvironmentVariable('NLINT_INSTALL_BROADCAST', '1', 'User')
            [Environment]::SetEnvironmentVariable('NLINT_INSTALL_BROADCAST', $null, 'User')
            Write-Host "nlint-install: added $Dir to the user PATH; open a new terminal to use nlint"
        }
    } finally {
        $key.Close()
    }
    if (-not (($env:Path -split ';') | Where-Object { $_.TrimEnd('\') -ieq $Dir.TrimEnd('\') })) {
        $env:Path = "$Dir;$env:Path"
    }
}

Install-Nlint -Version $Version
