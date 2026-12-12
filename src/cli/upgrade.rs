//! `nlint upgrade [--version X]`: replaces the running binary with a release build.
//!
//! It follows `install.sh` step for step. The asset is `nlint-<target>[.exe]`, and the target is
//! picked the same way (Rosetta 2 gets the native Apple silicon build, Linux always gets musl).
//! Downloads come from, in order: `NLINT_DOWNLOAD_BASE`; `gh release download` when `gh` is
//! installed and logged in; the GitHub API with `GH_TOKEN` (or `GITHUB_TOKEN`); the public
//! release URLs. Files are fetched by running `curl` (or PowerShell on Windows when `curl.exe` is
//! missing), checked against `SHA256SUMS` with the SHA-256 below, and swapped in by rename. On
//! Windows the running binary cannot be overwritten, so it is renamed aside to `nlint.exe.old`
//! first; that file is removed by the next upgrade.
//!
//! `nlint dev upgrade` runs golden cases for the pure parts (see [`dev`]).

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::json::{self, Value};

/// The GitHub repository releases are published in.
const REPO: &str = "NoksLabs/nlint";

const USAGE: &str = "\
Usage: nlint upgrade [--version VERSION]

Replaces this binary with a release build, after checking it against SHA256SUMS.
VERSION is `latest` (the default), `v0.2.0` or `0.2.0`.

Environment:
  NLINT_DOWNLOAD_BASE  base URL of a directory holding the release assets
  GH_TOKEN             GitHub token, used when the repository is private and `gh` is not logged in
";

pub fn main(args: &[String]) -> u8 {
    let mut version = String::from("latest");
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                return 0;
            }
            "--version" => match it.next() {
                Some(v) => version.clone_from(v),
                None => return usage_error("--version needs a value"),
            },
            s if s.starts_with("--version=") => version = s["--version=".len()..].to_string(),
            other => return usage_error(&format!("unexpected argument `{other}`")),
        }
    }
    match upgrade(&version) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("nlint upgrade: error: {e}");
            1
        }
    }
}

fn usage_error(msg: &str) -> u8 {
    eprint!("nlint upgrade: {msg}\n\n{USAGE}");
    2
}

fn upgrade(version: &str) -> Result<(), String> {
    let tag = normalize_version(version)?;
    let target = target_for(std::env::consts::OS, std::env::consts::ARCH, rosetta())?;
    let asset = asset_name(&target);
    let token = env_nonempty("GH_TOKEN").or_else(|| env_nonempty("GITHUB_TOKEN"));
    let source = choose_source(env_nonempty("NLINT_DOWNLOAD_BASE"), gh_logged_in, token)?;

    let exe = std::env::current_exe()
        .and_then(|p| p.canonicalize())
        .map_err(|e| format!("cannot locate the running binary: {e}"))?;
    let dir = exe
        .parent()
        .ok_or("the running binary has no parent directory")?
        .to_path_buf();

    let tmp = private_temp_dir()?;
    let result = download_and_swap(&source, &tag, &asset, &tmp, &exe, &dir);
    let _ = fs::remove_dir_all(&tmp);
    result
}

fn download_and_swap(
    source: &Source,
    tag: &str,
    asset: &str,
    tmp: &Path,
    exe: &Path,
    dir: &Path,
) -> Result<(), String> {
    eprintln!(
        "nlint upgrade: downloading {asset} ({tag}) from {}",
        source.label()
    );
    let sums_path = tmp.join("SHA256SUMS");
    let bin_path = tmp.join(asset);
    let fetcher = Fetcher::new(source, tag, tmp);
    fetcher
        .download("SHA256SUMS", &sums_path)
        .map_err(|e| with_hint(source, e))?;
    fetcher
        .download(asset, &bin_path)
        .map_err(|e| with_hint(source, e))?;

    let sums =
        fs::read_to_string(&sums_path).map_err(|e| format!("cannot read SHA256SUMS: {e}"))?;
    let expected = sums_lookup(&sums, asset)?;
    let bytes = fs::read(&bin_path).map_err(|e| format!("cannot read {asset}: {e}"))?;
    let actual = hex(&sha256(&bytes));
    if actual != expected {
        return Err(format!(
            "checksum mismatch for {asset}: expected {expected}, got {actual}; nothing was changed"
        ));
    }
    eprintln!("nlint upgrade: checksum ok ({actual})");

    let current = fs::read(exe).map_err(|e| format!("cannot read {}: {e}", exe.display()))?;
    if current == bytes {
        println!("already up to date: nlint {}", super::VERSION);
        return Ok(());
    }

    // Stage next to the binary so the final rename stays on one filesystem.
    let staged = dir.join(format!(".nlint-new-{}{}", std::process::id(), exe_suffix()));
    fs::write(&staged, &bytes).map_err(|e| {
        format!(
            "cannot write to {}: {e} (run the upgrade as the user that owns it)",
            dir.display()
        )
    })?;
    make_executable(&staged);
    let new_version = match Command::new(&staged).arg("--version").output() {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).trim().to_string(),
        _ => {
            let _ = fs::remove_file(&staged);
            return Err(format!(
                "the downloaded {asset} does not run on this machine"
            ));
        }
    };
    if let Err(e) = swap(&staged, exe) {
        let _ = fs::remove_file(&staged);
        return Err(e);
    }
    println!(
        "upgraded nlint {} to {new_version} at {}",
        super::VERSION,
        exe.display()
    );
    Ok(())
}

/// Creates a fresh directory for the downloads that only this user can enter. The name has a
/// random suffix and `create_dir` fails when the path exists, so a directory or link planted by
/// another user in a shared temp directory is never reused.
fn private_temp_dir() -> Result<PathBuf, String> {
    use std::hash::{BuildHasher, Hasher};
    let parent = std::env::temp_dir();
    let mut last = None;
    for attempt in 0u32..16 {
        // `RandomState` is seeded from the OS; the time and pid only make repeats less likely.
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u32(std::process::id());
        h.write_u32(attempt);
        if let Ok(t) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
            h.write_u128(t.as_nanos());
        }
        let dir = parent.join(format!("nlint-upgrade-{:016x}", h.finish()));
        match private_dir_builder().create(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => last = Some(e),
            Err(e) => return Err(format!("cannot create {}: {e}", dir.display())),
        }
    }
    Err(format!(
        "cannot create a private directory in {}: {}",
        parent.display(),
        last.map_or_else(String::new, |e| e.to_string())
    ))
}

/// A `DirBuilder` that creates directories only their owner can enter (mode 0700 on Unix).
#[cfg(unix)]
fn private_dir_builder() -> fs::DirBuilder {
    use std::os::unix::fs::DirBuilderExt;
    let mut builder = fs::DirBuilder::new();
    builder.mode(0o700);
    builder
}

/// On Windows the user's temp directory is already private to the user.
#[cfg(not(unix))]
fn private_dir_builder() -> fs::DirBuilder {
    fs::DirBuilder::new()
}

fn with_hint(source: &Source, e: String) -> String {
    match source {
        Source::Public => format!(
            "{e}\nif the repository is private, run `gh auth login` or set GH_TOKEN and try again"
        ),
        _ => e,
    }
}

#[cfg(unix)]
fn make_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o755));
}

#[cfg(not(unix))]
fn make_executable(_: &Path) {}

fn exe_suffix() -> &'static str {
    if cfg!(windows) { ".exe" } else { "" }
}

/// Moves `staged` over `exe`. A rename replaces the file atomically on Unix while it runs.
#[cfg(not(windows))]
fn swap(staged: &Path, exe: &Path) -> Result<(), String> {
    fs::rename(staged, exe).map_err(|e| format!("cannot replace {}: {e}", exe.display()))
}

/// Windows cannot overwrite a running executable but can rename it, so the old binary goes
/// aside to `nlint.exe.old` (removed on the next upgrade) and the new one takes its name.
#[cfg(windows)]
fn swap(staged: &Path, exe: &Path) -> Result<(), String> {
    let mut old = exe.as_os_str().to_owned();
    old.push(".old");
    let old = PathBuf::from(old);
    let _ = fs::remove_file(&old);
    fs::rename(exe, &old).map_err(|e| format!("cannot move {} aside: {e}", exe.display()))?;
    if let Err(e) = fs::rename(staged, exe) {
        let _ = fs::rename(&old, exe);
        return Err(format!("cannot replace {}: {e}", exe.display()));
    }
    Ok(())
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

/// `true` when an x86_64 process runs under Rosetta 2 on Apple silicon.
fn rosetta() -> bool {
    if !(cfg!(target_os = "macos") && cfg!(target_arch = "x86_64")) {
        return false;
    }
    Command::new("sysctl")
        .args(["-n", "hw.optional.arm64"])
        .stderr(Stdio::null())
        .output()
        .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "1")
}

fn gh_logged_in() -> bool {
    Command::new("gh")
        .args(["auth", "status"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

// ---------------------------------------------------------------------------------------------
// Pure parts (covered by `nlint dev upgrade`)

/// Normalises a version argument to a tag (`v0.2.0`) or `latest`. Anything other than `latest`
/// must match `^v?[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$`, the same check as `install.sh` and
/// `install.ps1`, so nothing but a version reaches the URL path.
fn normalize_version(v: &str) -> Result<String, String> {
    let v = v.trim();
    if v.is_empty() || v == "latest" {
        return Ok("latest".into());
    }
    let bare = v.strip_prefix('v').unwrap_or(v);
    if !is_version(bare) {
        return Err(format!(
            "invalid version `{v}` (expected latest, v0.2.0 or 0.2.0)"
        ));
    }
    Ok(format!("v{bare}"))
}

/// `MAJOR.MINOR.PATCH` with an optional `-PRERELEASE` of ASCII letters, digits and dots.
fn is_version(s: &str) -> bool {
    let (core, pre) = match s.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (s, None),
    };
    let numbers = core.split('.').collect::<Vec<_>>();
    numbers.len() == 3
        && numbers
            .iter()
            .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        && pre.is_none_or(|p| {
            !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.')
        })
}

/// The release target for an OS and CPU as named by `std::env::consts`.
fn target_for(os: &str, arch: &str, rosetta: bool) -> Result<String, String> {
    let arch = match arch {
        "x86_64" => "x86_64",
        "aarch64" => "aarch64",
        other => return Err(format!("no release build for the {other} CPU architecture")),
    };
    match os {
        "macos" if rosetta => Ok("aarch64-apple-darwin".into()),
        "macos" => Ok(format!("{arch}-apple-darwin")),
        "linux" => Ok(format!("{arch}-unknown-linux-musl")),
        // Windows on Arm runs the x86_64 build under emulation.
        "windows" => Ok("x86_64-pc-windows-msvc".into()),
        other => Err(format!("no release build for {other}")),
    }
}

fn asset_name(target: &str) -> String {
    if target.contains("windows") {
        format!("nlint-{target}.exe")
    } else {
        format!("nlint-{target}")
    }
}

#[derive(Debug, PartialEq)]
enum Source {
    /// A directory URL that holds the assets (`NLINT_DOWNLOAD_BASE`).
    Base { url: String, allow_http: bool },
    /// `gh release download`.
    Gh,
    /// The GitHub REST API with a token.
    Api(String),
    /// `https://github.com/<repo>/releases/...`.
    Public,
}

impl Source {
    fn label(&self) -> String {
        match self {
            Source::Base { url, .. } => url.clone(),
            Source::Gh => "gh release download".into(),
            Source::Api(_) => "the GitHub API with GH_TOKEN".into(),
            Source::Public => format!("https://github.com/{REPO}/releases"),
        }
    }
}

fn choose_source(
    base: Option<String>,
    gh_logged_in: impl FnOnce() -> bool,
    token: Option<String>,
) -> Result<Source, String> {
    if let Some(base) = base {
        let url = base.trim_end_matches('/').to_string();
        if url.starts_with("https://") {
            return Ok(Source::Base {
                url,
                allow_http: false,
            });
        }
        if is_loopback_http(&url) {
            return Ok(Source::Base {
                url,
                allow_http: true,
            });
        }
        return Err(format!(
            "NLINT_DOWNLOAD_BASE must be an https URL (or http on loopback): {url}"
        ));
    }
    if gh_logged_in() {
        return Ok(Source::Gh);
    }
    Ok(token.map_or(Source::Public, Source::Api))
}

/// `true` for an `http://` URL whose authority is exactly a loopback host (`127.0.0.1`,
/// `localhost` or `[::1]`) with an optional numeric port. The authority runs to the first `/`, `?`
/// or `#`, as curl parses it, so `http://127.0.0.1:80@example.org/` (user info) and
/// `http://localhost.example.com` are refused. `install.sh` and `install.ps1` apply the same rule.
fn is_loopback_http(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    ["127.0.0.1", "localhost", "[::1]"].iter().any(|host| {
        authority.strip_prefix(host).is_some_and(|port| {
            port.is_empty()
                || port
                    .strip_prefix(':')
                    .is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        })
    })
}

/// The URL of an asset for the sources that fetch a plain URL.
fn plain_url(source: &Source, tag: &str, asset: &str) -> Option<String> {
    match source {
        Source::Base { url, .. } => Some(format!("{url}/{asset}")),
        Source::Public if tag == "latest" => Some(format!(
            "https://github.com/{REPO}/releases/latest/download/{asset}"
        )),
        Source::Public => Some(format!(
            "https://github.com/{REPO}/releases/download/{tag}/{asset}"
        )),
        Source::Gh | Source::Api(_) => None,
    }
}

fn release_api_url(tag: &str) -> String {
    if tag == "latest" {
        format!("https://api.github.com/repos/{REPO}/releases/latest")
    } else {
        format!("https://api.github.com/repos/{REPO}/releases/tags/{tag}")
    }
}

fn gh_args(tag: &str, asset: &str, out: &Path) -> Vec<String> {
    let mut args = vec!["release".to_string(), "download".into()];
    if tag != "latest" {
        args.push(tag.into());
    }
    let out = out.display().to_string();
    for a in [
        "--repo",
        REPO,
        "--pattern",
        asset,
        "--output",
        &out,
        "--clobber",
    ] {
        args.push(a.into());
    }
    args
}

/// Finds the API download URL (`…/releases/assets/<id>`) of `asset` in a release JSON.
fn api_asset_url(release: &Value, asset: &str) -> Result<String, String> {
    let assets = release
        .get("assets")
        .and_then(Value::as_array)
        .ok_or("the release has no assets")?;
    assets
        .iter()
        .find(|a| a.get("name").and_then(Value::as_str) == Some(asset))
        .and_then(|a| a.get("url").and_then(Value::as_str))
        .map(str::to_string)
        .ok_or_else(|| format!("the release has no asset named {asset}"))
}

/// The lowercase hex SHA-256 listed for `asset` in a `SHA256SUMS` file (`<hex>  <name>`, or
/// `<hex> *<name>` in binary mode).
fn sums_lookup(sums: &str, asset: &str) -> Result<String, String> {
    for line in sums.lines() {
        let mut parts = line.split_whitespace();
        let (Some(hash), Some(name)) = (parts.next(), parts.next()) else {
            continue;
        };
        if name.strip_prefix('*').unwrap_or(name) != asset {
            continue;
        }
        let hash = hash.to_ascii_lowercase();
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("SHA256SUMS has a malformed hash for {asset}"));
        }
        return Ok(hash);
    }
    Err(format!("SHA256SUMS has no entry for {asset}"))
}

// ---------------------------------------------------------------------------------------------
// Downloads

struct Fetcher<'a> {
    source: &'a Source,
    tag: &'a str,
    tmp: &'a Path,
}

/// One HTTP GET, run by curl or PowerShell.
struct Request<'a> {
    url: &'a str,
    accept: Option<&'a str>,
    token: Option<&'a str>,
    allow_http: bool,
}

impl<'a> Fetcher<'a> {
    fn new(source: &'a Source, tag: &'a str, tmp: &'a Path) -> Self {
        Fetcher { source, tag, tmp }
    }

    fn download(&self, asset: &str, dest: &Path) -> Result<(), String> {
        match self.source {
            Source::Gh => {
                let status = Command::new("gh")
                    .args(gh_args(self.tag, asset, dest))
                    .stdout(Stdio::null())
                    .status()
                    .map_err(|e| format!("cannot run gh: {e}"))?;
                if status.success() {
                    Ok(())
                } else {
                    Err(format!(
                        "gh release download failed for {asset} ({})",
                        self.tag
                    ))
                }
            }
            Source::Api(token) => {
                let release_path = self.tmp.join("release.json");
                if !release_path.exists() {
                    let url = release_api_url(self.tag);
                    http_get(
                        &Request {
                            url: &url,
                            accept: Some("application/vnd.github+json"),
                            token: Some(token),
                            allow_http: false,
                        },
                        &release_path,
                    )
                    .map_err(|e| {
                        format!(
                            "cannot read release {} of {REPO} with GH_TOKEN: {e}",
                            self.tag
                        )
                    })?;
                }
                let text = fs::read(&release_path).map_err(|e| e.to_string())?;
                let release =
                    json::parse_bytes(&text).map_err(|e| format!("bad release JSON: {e}"))?;
                let url = api_asset_url(&release, asset)?;
                // curl drops the Authorization header on the redirect to the storage host.
                let req = Request {
                    url: &url,
                    accept: Some("application/octet-stream"),
                    token: Some(token),
                    allow_http: false,
                };
                http_get(&req, dest)
            }
            Source::Base { url: _, allow_http } => self.plain(asset, dest, *allow_http),
            Source::Public => self.plain(asset, dest, false),
        }
    }

    fn plain(&self, asset: &str, dest: &Path, allow_http: bool) -> Result<(), String> {
        let url = plain_url(self.source, self.tag, asset).unwrap_or_default();
        http_get(
            &Request {
                url: &url,
                accept: None,
                token: None,
                allow_http,
            },
            dest,
        )
    }
}

fn http_get(req: &Request, dest: &Path) -> Result<(), String> {
    match curl(req, dest) {
        Err(e) if cfg!(windows) && e.kind() == std::io::ErrorKind::NotFound => {
            powershell(req, dest)
        }
        Err(e) => Err(format!("cannot run curl: {e}")),
        Ok(result) => result,
    }
    .map_err(|e| format!("{e} ({})", req.url))
}

/// Seconds curl may take to connect, and to finish one transfer (as in `install.sh`).
const CONNECT_TIMEOUT: &str = "30";
const MAX_TIME: &str = "600";

/// Runs curl with the same flags as `install.sh`. The token goes through a config on stdin so it
/// never appears in the process list. `Err` only when curl cannot be started.
fn curl(req: &Request, dest: &Path) -> std::io::Result<Result<(), String>> {
    let proto = if req.allow_http {
        "=http,https"
    } else {
        "=https"
    };
    let config = match req.token.map(curl_config_header).transpose() {
        Ok(config) => config,
        Err(e) => return Ok(Err(e)),
    };
    let mut cmd = Command::new("curl");
    cmd.args(["--proto", proto, "--tlsv1.2", "-fsSL", "--retry", "3"])
        .args(["--connect-timeout", CONNECT_TIMEOUT, "--max-time", MAX_TIME])
        .arg("-o")
        .arg(dest)
        .stdout(Stdio::null());
    if let Some(accept) = req.accept {
        cmd.arg("-H").arg(format!("Accept: {accept}"));
    }
    if config.is_some() {
        cmd.args(["--config", "-"]).stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }
    cmd.arg(req.url);
    let mut child = cmd.spawn()?;
    if let (Some(config), Some(mut stdin)) = (config, child.stdin.take()) {
        let _ = stdin.write_all(config.as_bytes());
    }
    let status = child.wait()?;
    Ok(if status.success() {
        Ok(())
    } else {
        Err(format!("curl failed with {status}"))
    })
}

/// The curl config line that sends `token` as a bearer token. Inside a quoted config value curl
/// reads `\\` and `\"` as escapes, so those are escaped; a token with a control character
/// (a line break would start a new option) is refused.
fn curl_config_header(token: &str) -> Result<String, String> {
    if token.chars().any(char::is_control) {
        return Err("the GitHub token contains a control character".into());
    }
    let escaped = token.replace('\\', "\\\\").replace('"', "\\\"");
    Ok(format!("header = \"Authorization: Bearer {escaped}\"\n"))
}

/// The PowerShell fallback for Windows without `curl.exe`. Values go through the environment so
/// nothing needs quoting.
fn powershell(req: &Request, dest: &Path) -> Result<(), String> {
    const SCRIPT: &str = "$ErrorActionPreference = 'Stop'; $ProgressPreference = 'SilentlyContinue'; \
        [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12; \
        $h = @{}; \
        if ($env:NLINT_DL_ACCEPT) { $h['Accept'] = $env:NLINT_DL_ACCEPT }; \
        if ($env:NLINT_DL_TOKEN) { $h['Authorization'] = 'Bearer ' + $env:NLINT_DL_TOKEN }; \
        Invoke-WebRequest -UseBasicParsing -TimeoutSec 600 -Uri $env:NLINT_DL_URL -OutFile $env:NLINT_DL_OUT -Headers $h";
    if !req.allow_http && !req.url.starts_with("https://") {
        return Err("refusing a non-https URL".into());
    }
    let status = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT])
        .env("NLINT_DL_URL", req.url)
        .env("NLINT_DL_OUT", dest)
        .env("NLINT_DL_ACCEPT", req.accept.unwrap_or(""))
        .env("NLINT_DL_TOKEN", req.token.unwrap_or(""))
        .stdin(Stdio::null())
        .status()
        .map_err(|e| format!("cannot run curl or powershell: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("powershell download failed with {status}"))
    }
}

// ---------------------------------------------------------------------------------------------
// SHA-256 (FIPS 180-4), so verification does not depend on sha256sum/shasum/certutil.

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut tail = Vec::with_capacity(128);
    let full = data.len() - data.len() % 64;
    tail.extend_from_slice(&data[full..]);
    tail.push(0x80);
    while tail.len() % 64 != 56 {
        tail.push(0);
    }
    tail.extend_from_slice(&bit_len.to_be_bytes());
    for block in data[..full]
        .as_chunks::<64>()
        .0
        .iter()
        .chain(tail.as_chunks::<64>().0)
    {
        compress(&mut h, block);
    }
    let mut out = [0u8; 32];
    for (o, v) in out.as_chunks_mut::<4>().0.iter_mut().zip(h) {
        *o = v.to_be_bytes();
    }
    out
}

fn compress(h: &mut [u32; 8], block: &[u8; 64]) {
    let mut w = [0u32; 64];
    for (i, c) in block.as_chunks::<4>().0.iter().enumerate() {
        w[i] = u32::from_be_bytes(*c);
    }
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16]
            .wrapping_add(s0)
            .wrapping_add(w[i - 7])
            .wrapping_add(s1);
    }
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = *h;
    for i in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ (!e & g);
        let t1 = hh
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(K[i])
            .wrapping_add(w[i]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let t2 = s0.wrapping_add(maj);
        hh = g;
        g = f;
        f = e;
        e = d.wrapping_add(t1);
        d = c;
        c = b;
        b = a;
        a = t1.wrapping_add(t2);
    }
    for (x, v) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
        *x = x.wrapping_add(v);
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

// ---------------------------------------------------------------------------------------------
// `nlint dev upgrade`

/// `nlint dev upgrade <file>` or `nlint dev upgrade --golden <dir> [--bless]`. A case file is a
/// list of commands, one per line (`#` starts a comment); each is echoed as `> line` followed by
/// its result:
///
/// ```text
/// sha256 TEXT                    SHA-256 of TEXT (`\n` and `\\` escapes; empty TEXT allowed)
/// sha256-repeat N TEXT           SHA-256 of TEXT repeated N times
/// version ARG                    the tag `nlint upgrade --version ARG` asks for
/// target OS ARCH [rosetta]       the asset for std::env::consts OS and ARCH
/// source [base=URL] [gh] [token] the download source for that environment
/// url SOURCE TAG ASSET           the URL fetched; SOURCE is `public` or `base=URL`
/// release-api TAG                the API URL of a release
/// gh TAG ASSET                   the arguments to `gh`
/// curl-config TOKEN              the curl config line for TOKEN (`\n` and `\\` escapes)
/// sums ASSET ... end             the hash listed for ASSET in the SHA256SUMS lines up to `end`
/// api-asset ASSET ... end        the asset URL in the release JSON lines up to `end`
/// ```
pub fn dev(args: &[String]) -> u8 {
    let mut golden = None;
    let mut bless = false;
    let mut file = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--bless" => bless = true,
            "--golden" => match it.next() {
                Some(d) => golden = Some(PathBuf::from(d)),
                None => return dev_usage(),
            },
            s if !s.starts_with('-') && file.is_none() => file = Some(PathBuf::from(s)),
            _ => return dev_usage(),
        }
    }
    let read = |p: &Path| fs::read_to_string(p).map(|s| s.replace("\r\n", "\n"));
    if let Some(dir) = golden {
        return json::dev::run_golden(&dir, bless, |case| {
            read(case)
                .map(|s| render_case(&s))
                .map_err(|e| e.to_string())
        });
    }
    let Some(file) = file else { return dev_usage() };
    match read(&file) {
        Ok(src) => {
            print!("{}", render_case(&src));
            0
        }
        Err(e) => {
            eprintln!("nlint: cannot read {}: {e}", file.display());
            2
        }
    }
}

fn dev_usage() -> u8 {
    eprintln!("usage: nlint dev upgrade <file>\n       nlint dev upgrade --golden <dir> [--bless]");
    2
}

fn render_case(src: &str) -> String {
    let mut out = String::new();
    let mut lines = src.lines();
    while let Some(line) = lines.next() {
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        out.push_str("> ");
        out.push_str(line);
        out.push('\n');
        let (cmd, rest) = line.split_once(' ').unwrap_or((line, ""));
        let words: Vec<&str> = rest.split_whitespace().collect();
        let result = match cmd {
            "sha256" => Ok(hex(&sha256(unescape(rest).as_bytes()))),
            "sha256-repeat" => match rest.split_once(' ') {
                Some((n, text)) => match n.parse::<usize>() {
                    Ok(n) => Ok(hex(&sha256(unescape(text).repeat(n).as_bytes()))),
                    Err(e) => Err(format!("bad count: {e}")),
                },
                None => Err("usage: sha256-repeat N TEXT".into()),
            },
            "version" => normalize_version(rest),
            "target" => match words.as_slice() {
                [os, arch] => target_for(os, arch, false).map(|t| asset_name(&t)),
                [os, arch, "rosetta"] => target_for(os, arch, true).map(|t| asset_name(&t)),
                _ => Err("usage: target OS ARCH [rosetta]".into()),
            },
            "source" => {
                let base = words
                    .iter()
                    .find_map(|w| w.strip_prefix("base="))
                    .map(str::to_string);
                let token = words.contains(&"token").then(|| "secret".to_string());
                let gh = words.contains(&"gh");
                choose_source(base, || gh, token).map(|s| match s {
                    Source::Base { url, allow_http } => {
                        format!("base {url} (http allowed: {allow_http})")
                    }
                    Source::Gh => "gh".into(),
                    Source::Api(_) => "api".into(),
                    Source::Public => "public".into(),
                })
            }
            "url" => match words.as_slice() {
                [source, tag, asset] => {
                    let source = match source.strip_prefix("base=") {
                        Some(url) => choose_source(Some(url.to_string()), || false, None),
                        None => Ok(Source::Public),
                    };
                    source.map(|s| plain_url(&s, tag, asset).unwrap_or_default())
                }
                _ => Err("usage: url SOURCE TAG ASSET".into()),
            },
            "release-api" => Ok(release_api_url(rest.trim())),
            "curl-config" => curl_config_header(&unescape(rest)).map(|l| l.trim_end().to_string()),
            "gh" => match words.as_slice() {
                [tag, asset] => Ok(format!(
                    "gh {}",
                    gh_args(tag, asset, Path::new("OUT")).join(" ")
                )),
                _ => Err("usage: gh TAG ASSET".into()),
            },
            "sums" | "api-asset" => {
                let mut body = String::new();
                for l in lines.by_ref() {
                    if l == "end" {
                        break;
                    }
                    body.push_str(l);
                    body.push('\n');
                }
                let asset = rest.trim();
                if cmd == "sums" {
                    sums_lookup(&body, asset)
                } else {
                    json::parse(&body)
                        .map_err(|e| format!("bad JSON: {e}"))
                        .and_then(|v| api_asset_url(&v, asset))
                }
            }
            other => Err(format!("unknown command `{other}`")),
        };
        match result {
            Ok(s) => out.push_str(&s),
            Err(e) => {
                out.push_str("error: ");
                out.push_str(&e);
            }
        }
        out.push('\n');
    }
    out
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        match (c, c == '\\') {
            (_, true) => match chars.next() {
                Some('n') => out.push('\n'),
                Some(other) => out.push(other),
                None => out.push('\\'),
            },
            (c, false) => out.push(c),
        }
    }
    out
}
