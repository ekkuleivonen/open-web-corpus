use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail, ensure};
use flate2::read::GzDecoder;
use reqwest::header::LOCATION;
use reqwest::{Client, StatusCode, redirect};
pub use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tar::Archive;
use tempfile::{Builder, TempDir};
use tokio::process::Command;
use url::Url;

pub const DEFAULT_RELEASES_URL: &str = "https://github.com/ekkuleivonen/open-web-corpus/releases";
pub const NO_UPDATE_CHECK_ENV: &str = "OWC_NO_UPDATE_CHECK";
pub const RELEASES_URL_ENV: &str = "OWC_RELEASES_URL";
pub const NO_BROWSER_ENV: &str = "OWC_NO_BROWSER";
pub const CACHE_TTL: Duration = Duration::from_secs(6 * 3600);

const CHECK_TIMEOUT: Duration = Duration::from_secs(15);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_CHECKSUMS_BYTES: usize = 1 << 20;
const MAX_ARCHIVE_BYTES: u64 = 512 << 20;
const CACHE_FILE: &str = "update-check.json";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseInfo {
    pub version: String,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CachedCheck {
    pub checked_at: u64,
    pub latest: Option<ReleaseInfo>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckOutcome {
    UpToDate {
        current: String,
        latest: String,
    },
    UpdateAvailable {
        current: String,
        latest: ReleaseInfo,
    },
    Ahead {
        current: String,
        latest: String,
    },
    Disabled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseSource {
    base_url: String,
}

impl ReleaseSource {
    pub fn from_env() -> Self {
        let base_url = std::env::var(RELEASES_URL_ENV)
            .ok()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_RELEASES_URL.to_owned());
        Self::new(base_url)
    }

    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_owned(),
        }
    }

    pub fn latest_url(&self) -> String {
        format!("{}/latest", self.base_url)
    }

    pub fn tag_url(&self, version: &str) -> String {
        format!("{}/tag/v{version}", self.base_url)
    }

    pub fn asset_url(&self, version: &str, name: &str) -> String {
        format!("{}/download/v{version}/{name}", self.base_url)
    }
}

fn is_windows_target(target: &str) -> bool {
    target.contains("windows")
}

pub fn cli_archive_name(target: &str) -> String {
    if is_windows_target(target) {
        format!("owc-{target}.zip")
    } else {
        format!("owc-{target}.tar.gz")
    }
}

pub fn desktop_archive_name(target: &str) -> String {
    if is_windows_target(target) {
        format!("open-web-corpus-desktop-{target}.zip")
    } else {
        format!("open-web-corpus-desktop-{target}.tar.gz")
    }
}

pub fn updates_disabled() -> bool {
    std::env::var(NO_UPDATE_CHECK_ENV)
        .ok()
        .is_some_and(|value| {
            let trimmed = value.trim();
            !trimmed.is_empty() && trimmed != "0" && !trimmed.eq_ignore_ascii_case("false")
        })
}

pub fn current_target() -> Result<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Ok("aarch64-apple-darwin"),
        ("macos", "x86_64") => Ok("x86_64-apple-darwin"),
        ("linux", "x86_64") => Ok("x86_64-unknown-linux-gnu"),
        ("linux", "aarch64") => Ok("aarch64-unknown-linux-gnu"),
        ("windows", "x86_64") => Ok("x86_64-pc-windows-msvc"),
        (os, arch) => bail!("unsupported platform for self-update: {os}/{arch}"),
    }
}

pub fn parse_version(text: &str) -> Result<Version> {
    let trimmed = text.trim();
    let stripped = trimmed.strip_prefix('v').unwrap_or(trimmed);
    Version::parse(stripped).with_context(|| format!("invalid release version: {text}"))
}

pub fn is_newer(current: &str, candidate: &str) -> Result<bool> {
    Ok(parse_version(candidate)? > parse_version(current)?)
}

pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn cache_path(data_dir: &Path) -> PathBuf {
    data_dir.join(CACHE_FILE)
}

pub fn read_fresh_cache(data_dir: &Path, now: u64) -> Option<CachedCheck> {
    let bytes = fs::read(cache_path(data_dir)).ok()?;
    let cached: CachedCheck = serde_json::from_slice(&bytes).ok()?;
    let age = now.checked_sub(cached.checked_at)?;
    (age < CACHE_TTL.as_secs()).then_some(cached)
}

pub fn write_cache(data_dir: &Path, check: &CachedCheck) -> Result<()> {
    fs::create_dir_all(data_dir)
        .with_context(|| format!("cannot create {}", data_dir.display()))?;
    let bytes = serde_json::to_vec_pretty(check)?;
    let mut temp = Builder::new()
        .prefix(".update-check-")
        .tempfile_in(data_dir)
        .with_context(|| format!("cannot write update cache in {}", data_dir.display()))?;
    temp.write_all(&bytes)?;
    temp.flush()?;
    let dest = cache_path(data_dir);
    temp.persist(&dest)
        .map_err(|error| error.error)
        .with_context(|| format!("cannot save {}", dest.display()))?;
    Ok(())
}

pub fn cached_update(data_dir: &Path, current_version: &str, now: u64) -> Option<ReleaseInfo> {
    let cached = read_fresh_cache(data_dir, now)?;
    let latest = cached.latest?;
    is_newer(current_version, &latest.version)
        .ok()
        .filter(|newer| *newer)
        .map(|_| latest)
}

fn validate_url(url: &Url) -> Result<()> {
    match url.scheme() {
        "https" => Ok(()),
        "http" => {
            let loopback = match url.host() {
                Some(url::Host::Domain(host)) => host.eq_ignore_ascii_case("localhost"),
                Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
                Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
                None => false,
            };
            ensure!(loopback, "refusing insecure update URL: {url}");
            Ok(())
        }
        other => bail!("unsupported update URL scheme: {other}"),
    }
}

fn build_client(timeout: Duration, follow_redirects: bool) -> Result<Client> {
    let mut builder = Client::builder()
        .timeout(timeout)
        .user_agent(format!("owc/{}", env!("CARGO_PKG_VERSION")));
    if !follow_redirects {
        builder = builder.redirect(redirect::Policy::none());
    }
    builder.build().context("cannot build HTTP client")
}

fn extract_tag_version(url: &Url) -> Result<String> {
    let segments: Vec<_> = url
        .path_segments()
        .ok_or_else(|| anyhow!("release redirect URL has no path: {url}"))?
        .collect();
    let tag = segments
        .windows(2)
        .rev()
        .find_map(|pair| (pair[0] == "tag" && !pair[1].is_empty()).then_some(pair[1]))
        .ok_or_else(|| anyhow!("release redirect did not point to a tag: {url}"))?;
    let parsed = parse_version(tag)?;
    Ok(parsed.to_string())
}

pub async fn fetch_latest(source: &ReleaseSource) -> Result<ReleaseInfo> {
    let latest_url = Url::parse(&source.latest_url())
        .with_context(|| format!("invalid releases URL: {}", source.latest_url()))?;
    validate_url(&latest_url)?;
    let client = build_client(CHECK_TIMEOUT, false)?;
    let mut response = client
        .head(latest_url.clone())
        .send()
        .await
        .with_context(|| format!("could not reach {latest_url}"))?;
    if response.status() == StatusCode::METHOD_NOT_ALLOWED {
        response = client
            .get(latest_url.clone())
            .send()
            .await
            .with_context(|| format!("could not reach {latest_url}"))?;
    }
    let status = response.status();
    ensure!(
        status.is_redirection(),
        "unexpected response checking latest release at {latest_url}: HTTP {status}"
    );
    let location = response
        .headers()
        .get(LOCATION)
        .ok_or_else(|| anyhow!("release redirect from {latest_url} had no Location header"))?
        .to_str()
        .context("release redirect Location header was not valid UTF-8")?;
    let resolved = latest_url
        .join(location)
        .with_context(|| format!("invalid release redirect Location: {location}"))?;
    validate_url(&resolved)?;
    let version = extract_tag_version(&resolved)?;
    Ok(ReleaseInfo {
        version,
        url: resolved.to_string(),
    })
}

pub async fn check_for_update(
    source: &ReleaseSource,
    current_version: &str,
    data_dir: Option<&Path>,
) -> Result<CheckOutcome> {
    if updates_disabled() {
        return Ok(CheckOutcome::Disabled);
    }
    let current = parse_version(current_version)?;
    let now = now_unix_secs();
    let result = fetch_latest(source).await;
    if let Some(dir) = data_dir {
        let entry = match &result {
            Ok(info) => CachedCheck {
                checked_at: now,
                latest: Some(info.clone()),
                error: None,
            },
            Err(error) => CachedCheck {
                checked_at: now,
                latest: None,
                error: Some(error.to_string()),
            },
        };
        let _ = write_cache(dir, &entry);
    }
    let latest = result?;
    let latest_ver = parse_version(&latest.version)?;
    if latest_ver > current {
        Ok(CheckOutcome::UpdateAvailable {
            current: current.to_string(),
            latest,
        })
    } else if latest_ver == current {
        Ok(CheckOutcome::UpToDate {
            current: current.to_string(),
            latest: latest.version,
        })
    } else {
        Ok(CheckOutcome::Ahead {
            current: current.to_string(),
            latest: latest.version,
        })
    }
}

fn hex_lower(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

pub fn parse_sha256sums(text: &str, filename: &str) -> Result<String> {
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(sum) = parts.next() else {
            continue;
        };
        let Some(name) = parts.next() else {
            continue;
        };
        let normalized = name.strip_prefix('*').unwrap_or(name);
        if normalized == filename {
            ensure!(
                sum.len() == 64 && sum.bytes().all(|b| b.is_ascii_hexdigit()),
                "invalid SHA-256 entry for {filename} in SHA256SUMS.txt"
            );
            return Ok(sum.to_ascii_lowercase());
        }
    }
    bail!("checksum for {filename} not found in SHA256SUMS.txt")
}

async fn download_text(client: &Client, url: &Url, max_bytes: usize) -> Result<String> {
    validate_url(url)?;
    let mut response = client
        .get(url.clone())
        .send()
        .await
        .with_context(|| format!("could not download {url}"))?;
    validate_url(response.url())?;
    let status = response.status();
    ensure!(
        status.is_success(),
        "download failed for {url}: HTTP {status}"
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .with_context(|| format!("interrupted while reading {url}"))?
    {
        ensure!(
            bytes.len().saturating_add(chunk.len()) <= max_bytes,
            "{url} exceeded the maximum allowed size"
        );
        bytes.extend_from_slice(&chunk);
    }
    String::from_utf8(bytes).with_context(|| format!("{url} was not valid UTF-8"))
}

pub async fn download_verified_archive(
    source: &ReleaseSource,
    version: &str,
    archive_name: &str,
    dest_dir: &Path,
) -> Result<PathBuf> {
    let client = build_client(DOWNLOAD_TIMEOUT, true)?;
    let sums_url = Url::parse(&source.asset_url(version, "SHA256SUMS.txt"))?;
    let sums_text = download_text(&client, &sums_url, MAX_CHECKSUMS_BYTES).await?;
    let expected = parse_sha256sums(&sums_text, archive_name)?;

    let archive_url = Url::parse(&source.asset_url(version, archive_name))?;
    validate_url(&archive_url)?;
    let mut response = client
        .get(archive_url.clone())
        .send()
        .await
        .with_context(|| format!("could not download {archive_url}"))?;
    validate_url(response.url())?;
    let status = response.status();
    ensure!(
        status.is_success(),
        "download failed for {archive_url}: HTTP {status}"
    );

    let archive_path = dest_dir.join(archive_name);
    let mut file = File::create(&archive_path)
        .with_context(|| format!("cannot create {}", archive_path.display()))?;
    let mut hasher = Sha256::new();
    let mut total: u64 = 0;
    while let Some(chunk) = response
        .chunk()
        .await
        .with_context(|| format!("interrupted while downloading {archive_url}"))?
    {
        total = total.saturating_add(chunk.len() as u64);
        ensure!(
            total <= MAX_ARCHIVE_BYTES,
            "{archive_name} exceeded the maximum allowed size"
        );
        hasher.update(&chunk);
        file.write_all(&chunk)
            .with_context(|| format!("cannot write {}", archive_path.display()))?;
    }
    file.flush()?;
    drop(file);

    let actual = hex_lower(&hasher.finalize());
    ensure!(
        actual == expected,
        "checksum mismatch for {archive_name} (expected {expected}, got {actual})"
    );
    Ok(archive_path)
}

pub fn unpack_tar_gz(archive_path: &Path, dest_dir: &Path) -> Result<()> {
    let file = File::open(archive_path)
        .with_context(|| format!("cannot open {}", archive_path.display()))?;
    let decoder = GzDecoder::new(file);
    let mut archive = Archive::new(decoder);
    for entry in archive.entries()? {
        let mut entry = entry?;
        let rel = entry.path()?.into_owned();
        ensure!(
            !rel.is_absolute()
                && rel.components().all(|c| !matches!(
                    c,
                    Component::ParentDir | Component::RootDir | Component::Prefix(_)
                )),
            "archive contained an unsafe path: {}",
            rel.display()
        );
        ensure!(
            !entry.header().entry_type().is_symlink()
                && !entry.header().entry_type().is_hard_link(),
            "archive contained an unsupported link: {}",
            rel.display()
        );
        let out_path = dest_dir.join(&rel);
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)?;
        }
        entry.unpack(&out_path)?;
    }
    Ok(())
}

pub fn unpack_zip(archive_path: &Path, dest_dir: &Path) -> Result<()> {
    let file = File::open(archive_path)
        .with_context(|| format!("cannot open {}", archive_path.display()))?;
    let mut archive = zip::ZipArchive::new(file)
        .with_context(|| format!("cannot read zip archive {}", archive_path.display()))?;
    let mut total_unpacked: u64 = 0;
    let mut buf = [0u8; 32 * 1024];
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        let Some(rel) = entry.enclosed_name() else {
            let name = String::from_utf8_lossy(entry.name_raw());
            bail!("archive contained an unsafe path: {name}");
        };
        ensure!(
            !rel.is_absolute()
                && rel.components().all(|c| !matches!(
                    c,
                    Component::ParentDir | Component::RootDir | Component::Prefix(_)
                )),
            "archive contained an unsafe path: {}",
            rel.display()
        );
        ensure!(
            !entry.is_symlink(),
            "archive contained an unsupported link: {}",
            rel.display()
        );
        let out_path = dest_dir.join(&rel);
        if entry.is_dir() {
            fs::create_dir_all(&out_path)?;
            continue;
        }
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out = File::create(&out_path)?;
        loop {
            let read = entry.read(&mut buf)?;
            if read == 0 {
                break;
            }
            total_unpacked = total_unpacked.saturating_add(read as u64);
            ensure!(
                total_unpacked <= MAX_ARCHIVE_BYTES,
                "archive exceeded the maximum allowed unpacked size"
            );
            out.write_all(&buf[..read])?;
        }
        out.flush()?;
    }
    Ok(())
}

fn canonical_install_path(path: &Path) -> PathBuf {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    #[cfg(windows)]
    {
        if let Some(raw) = resolved.to_str()
            && let Some(stripped) = raw.strip_prefix(r"\\?\")
            && !stripped.starts_with(r"UNC\")
        {
            return PathBuf::from(stripped);
        }
    }
    resolved
}

fn normalized_path_str(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

pub fn check_cli_install_target(exe_path: &Path) -> Result<PathBuf> {
    let resolved = canonical_install_path(exe_path);
    let path_str = normalized_path_str(&resolved);
    if path_str.contains("/target/debug/") || path_str.contains("/target/release/") {
        bail!(
            "This looks like a development build ({}). Rebuild from source instead of running `owc update`.",
            resolved.display()
        );
    }
    if path_str.contains(".app/Contents/MacOS/") {
        bail!(
            "This owc belongs to the Open Web Corpus desktop app ({}). Update from the desktop app so both stay in sync.",
            resolved.display()
        );
    }
    let parent = resolved
        .parent()
        .ok_or_else(|| anyhow!("cannot determine install folder for {}", resolved.display()))?;
    if parent.join("owc-desktop").is_file() || parent.join("owc-desktop.exe").is_file() {
        bail!(
            "This owc belongs to the Open Web Corpus desktop app ({}). Update from the desktop app so both stay in sync.",
            resolved.display()
        );
    }
    for managed in ["/nix/store/", "/Cellar/", "/usr/bin", "/usr/sbin"] {
        if path_str.starts_with(managed) || path_str.contains(managed) {
            bail!(
                "Cannot replace {} because it appears to be managed by a package manager. Update it with your package manager instead.",
                resolved.display()
            );
        }
    }
    Builder::new()
        .prefix(".owc-update-probe-")
        .tempfile_in(parent)
        .map_err(|_| {
            anyhow!(
                "Cannot replace {} because {} is not writable. Update it manually or with your package manager.",
                resolved.display(),
                parent.display()
            )
        })?;
    Ok(resolved)
}

pub struct StagedCli {
    _dir: TempDir,
    pub binary: PathBuf,
    pub version: String,
}

#[cfg(unix)]
fn set_executable(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
        .with_context(|| format!("cannot mark {} executable", path.display()))
}

#[cfg(not(unix))]
fn set_executable(_path: &Path) -> Result<()> {
    Ok(())
}

#[cfg(windows)]
fn hidden_command(program: &Path) -> Command {
    let mut cmd = Command::new(program);
    cmd.creation_flags(0x0800_0000);
    cmd
}

#[cfg(not(windows))]
fn hidden_command(program: &Path) -> Command {
    Command::new(program)
}

async fn verify_staged_version(binary: &Path, expected_version: &str) -> Result<()> {
    let output = hidden_command(binary)
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .await
        .with_context(|| format!("downloaded owc could not run at {}", binary.display()))?;
    ensure!(
        output.status.success(),
        "downloaded owc failed `--version` check"
    );
    let actual = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let expected = format!("owc {expected_version}");
    ensure!(
        actual == expected,
        "downloaded owc reported `{actual}`, expected `{expected}`"
    );
    Ok(())
}

async fn run_staged_browser_install(binary: &Path, data_dir: Option<&Path>) -> Result<()> {
    if std::env::var_os(NO_BROWSER_ENV).is_some() {
        return Ok(());
    }
    let mut cmd = hidden_command(binary);
    if let Some(dir) = data_dir {
        cmd.arg("--data").arg(dir);
    }
    let output = cmd
        .args(["browser", "install"])
        .stdin(Stdio::null())
        .output()
        .await
        .with_context(|| format!("could not run browser install from {}", binary.display()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        if stderr.is_empty() {
            bail!("could not install the browser for the new release");
        }
        bail!("could not install the browser for the new release: {stderr}");
    }
    Ok(())
}

pub async fn stage_cli(
    source: &ReleaseSource,
    current_version: &str,
    target_version: &str,
    target_triple: &str,
    data_dir: Option<&Path>,
    run_browser_install: bool,
) -> Result<StagedCli> {
    let current = parse_version(current_version)?;
    let target = parse_version(target_version)?;
    ensure!(
        target > current,
        "refusing to install {target}: current version is {current}"
    );
    let dir = TempDir::new().context("cannot create temporary staging directory")?;
    let archive_name = cli_archive_name(target_triple);
    let archive_path =
        download_verified_archive(source, &target.to_string(), &archive_name, dir.path()).await?;
    let unpack_dir = dir.path().join("unpacked");
    fs::create_dir_all(&unpack_dir)?;
    let binary = if is_windows_target(target_triple) {
        unpack_zip(&archive_path, &unpack_dir)?;
        unpack_dir.join("owc.exe")
    } else {
        unpack_tar_gz(&archive_path, &unpack_dir)?;
        unpack_dir.join("owc")
    };
    ensure!(
        binary.is_file(),
        "archive {archive_name} did not contain {}",
        binary.file_name().unwrap_or_default().to_string_lossy()
    );
    set_executable(&binary)?;
    verify_staged_version(&binary, &target.to_string()).await?;
    if run_browser_install {
        run_staged_browser_install(&binary, data_dir).await?;
    }
    Ok(StagedCli {
        _dir: dir,
        binary,
        version: target.to_string(),
    })
}

const WINDOWS_OLD_PREFIX: &str = ".owc-update-old-";
const WINDOWS_BACKUP_PREFIX: &str = ".owc-update-backup-";

fn same_as_current_exe(path: &Path) -> bool {
    let Ok(current) = std::env::current_exe().and_then(fs::canonicalize) else {
        return false;
    };
    let Ok(target) = fs::canonicalize(path) else {
        return false;
    };
    current == target
}

pub fn cleanup_install_dir(exe_path: &Path) {
    if let Some(dir) = canonical_install_path(exe_path).parent() {
        cleanup_old_update_files(dir);
    }
}

fn cleanup_old_update_files(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_name().to_str().is_some_and(|name| {
            name.starts_with(WINDOWS_OLD_PREFIX) || name.starts_with(WINDOWS_BACKUP_PREFIX)
        }) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

#[cfg(windows)]
fn is_retryable_windows_error(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::PermissionDenied
        || matches!(error.raw_os_error(), Some(5 | 32 | 33))
}

#[cfg(windows)]
fn rename_with_retry(from: &Path, to: &Path) -> io::Result<()> {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(error)
                if is_retryable_windows_error(&error) && std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg(not(windows))]
fn rename_with_retry(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)
}

fn unique_prefixed_path(dir: &Path, prefix: &str, stem: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    dir.join(format!("{prefix}{stem}-{}-{nanos}.old", std::process::id()))
}

fn stage_temp_copy(staged: &Path, parent: &Path) -> Result<tempfile::NamedTempFile> {
    let mut temp = Builder::new()
        .prefix(".owc-replace-")
        .tempfile_in(parent)
        .with_context(|| format!("cannot stage replacement in {}", parent.display()))?;
    let mut src = File::open(staged)
        .with_context(|| format!("cannot open staged binary {}", staged.display()))?;
    io::copy(&mut src, &mut temp)?;
    temp.flush()?;
    set_executable(temp.path())?;
    Ok(temp)
}

fn replace_file_in_place(staged: &Path, dest: &Path) -> Result<()> {
    ensure!(
        !dest.is_dir(),
        "cannot replace directory {}",
        dest.display()
    );
    let parent = dest
        .parent()
        .ok_or_else(|| anyhow!("cannot determine parent directory for {}", dest.display()))?;
    let temp = stage_temp_copy(staged, parent)?;
    #[cfg(not(windows))]
    {
        temp.persist(dest)
            .map_err(|error| error.error)
            .with_context(|| format!("cannot replace {}", dest.display()))?;
        Ok(())
    }
    #[cfg(windows)]
    {
        let err = match temp.persist(dest) {
            Ok(_) => return Ok(()),
            Err(error) => error,
        };
        if !dest.exists() || !is_retryable_windows_error(&err.error) {
            return Err(err.error).with_context(|| format!("cannot replace {}", dest.display()));
        }
        let stem = dest
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("bin");
        let aside = unique_prefixed_path(parent, WINDOWS_OLD_PREFIX, stem);
        rename_with_retry(dest, &aside)
            .with_context(|| format!("cannot move current {} aside", dest.display()))?;
        if let Err(persist_err) = err.file.persist(dest) {
            let _ = rename_with_retry(&aside, dest);
            return Err(persist_err.error)
                .with_context(|| format!("cannot replace {}", dest.display()));
        }
        let _ = fs::remove_file(&aside);
        Ok(())
    }
}

pub fn replace_executable(staged: &Path, target_path: Option<&Path>) -> Result<()> {
    match target_path {
        None => self_replace::self_replace(staged)
            .context("could not replace the running owc executable"),
        Some(dest) if same_as_current_exe(dest) => self_replace::self_replace(staged)
            .context("could not replace the running owc executable"),
        Some(dest) => {
            if let Some(parent) = dest.parent() {
                cleanup_old_update_files(parent);
            }
            replace_file_in_place(staged, dest)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DesktopInstall {
    MacApp {
        app_dir: PathBuf,
        exe_name: String,
    },
    LinuxDir {
        install_dir: PathBuf,
    },
    WindowsDir {
        install_dir: PathBuf,
        exe_name: String,
    },
}

impl DesktopInstall {
    pub fn bundled_owc_path(&self) -> PathBuf {
        match self {
            DesktopInstall::MacApp { app_dir, .. } => app_dir.join("Contents/MacOS/owc"),
            DesktopInstall::LinuxDir { install_dir } => install_dir.join("owc"),
            DesktopInstall::WindowsDir { install_dir, .. } => install_dir.join("owc.exe"),
        }
    }

    pub fn relaunch_target(&self) -> PathBuf {
        match self {
            DesktopInstall::MacApp { app_dir, .. } => app_dir.clone(),
            DesktopInstall::LinuxDir { install_dir } => install_dir.join("owc-desktop"),
            DesktopInstall::WindowsDir {
                install_dir,
                exe_name,
            } => install_dir.join(exe_name),
        }
    }

    fn destination_dir(&self) -> &Path {
        match self {
            DesktopInstall::MacApp { app_dir, .. } => app_dir,
            DesktopInstall::LinuxDir { install_dir }
            | DesktopInstall::WindowsDir { install_dir, .. } => install_dir,
        }
    }
}

pub fn check_desktop_install_target(exe_path: &Path) -> Result<DesktopInstall> {
    let resolved = canonical_install_path(exe_path);
    let path_str = normalized_path_str(&resolved);
    if path_str.contains("/target/debug/") || path_str.contains("/target/release/") {
        bail!(
            "This looks like a development build ({}). Rebuild from source instead of updating in-app.",
            resolved.display()
        );
    }
    for managed in [
        "/nix/store/",
        "/Cellar/",
        "/usr/bin",
        "/usr/lib",
        "/usr/sbin",
    ] {
        if path_str.starts_with(managed) || path_str.contains(managed) {
            bail!(
                "Cannot replace {} because it appears to be managed by a package manager.",
                resolved.display()
            );
        }
    }

    let install = if let Some(macos_dir) = resolved.parent()
        && macos_dir.file_name().is_some_and(|n| n == "MacOS")
        && let Some(contents_dir) = macos_dir.parent()
        && contents_dir.file_name().is_some_and(|n| n == "Contents")
        && let Some(app_dir) = contents_dir.parent()
        && app_dir
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
    {
        let exe_name = resolved
            .file_name()
            .ok_or_else(|| anyhow!("cannot determine macOS executable name"))?
            .to_string_lossy()
            .into_owned();
        DesktopInstall::MacApp {
            app_dir: app_dir.to_path_buf(),
            exe_name,
        }
    } else if cfg!(windows)
        || resolved
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
    {
        let install_dir = resolved
            .parent()
            .ok_or_else(|| anyhow!("cannot determine install folder for {}", resolved.display()))?;
        let exe_name = resolved
            .file_name()
            .ok_or_else(|| anyhow!("cannot determine Windows executable name"))?
            .to_string_lossy()
            .into_owned();
        ensure!(
            install_dir.join("owc.exe").is_file(),
            "Cannot locate bundled owc.exe beside {}. Reinstall using the desktop installer.",
            resolved.display()
        );
        DesktopInstall::WindowsDir {
            install_dir: install_dir.to_path_buf(),
            exe_name,
        }
    } else {
        let install_dir = resolved
            .parent()
            .ok_or_else(|| anyhow!("cannot determine install folder for {}", resolved.display()))?;
        ensure!(
            install_dir.join("owc").is_file(),
            "Cannot locate bundled owc beside {}. Reinstall using the desktop installer.",
            resolved.display()
        );
        DesktopInstall::LinuxDir {
            install_dir: install_dir.to_path_buf(),
        }
    };

    let probe_dir = match &install {
        DesktopInstall::WindowsDir { install_dir, .. } => install_dir.as_path(),
        DesktopInstall::MacApp { .. } | DesktopInstall::LinuxDir { .. } => {
            let dest = install.destination_dir();
            dest.parent().ok_or_else(|| {
                anyhow!("cannot determine parent directory for {}", dest.display())
            })?
        }
    };
    Builder::new()
        .prefix(".owc-desktop-probe-")
        .tempfile_in(probe_dir)
        .map_err(|_| {
            anyhow!(
                "Cannot replace {} because {} is not writable.",
                install.destination_dir().display(),
                probe_dir.display()
            )
        })?;
    Ok(install)
}

pub struct StagedDesktop {
    _dir: TempDir,
    pub payload_dir: PathBuf,
    pub owc_binary: PathBuf,
    pub version: String,
    pub url: String,
}

pub async fn stage_desktop(
    source: &ReleaseSource,
    current_version: &str,
    target_version: &str,
    target_triple: &str,
    data_dir: Option<&Path>,
    run_browser_install: bool,
) -> Result<StagedDesktop> {
    let current = parse_version(current_version)?;
    let target = parse_version(target_version)?;
    ensure!(
        target > current,
        "refusing to install {target}: current version is {current}"
    );
    let dir = TempDir::new().context("cannot create temporary staging directory")?;
    let archive_name = desktop_archive_name(target_triple);
    let archive_path =
        download_verified_archive(source, &target.to_string(), &archive_name, dir.path()).await?;
    let unpack_dir = dir.path().join("unpacked");
    fs::create_dir_all(&unpack_dir)?;
    if is_windows_target(target_triple) {
        unpack_zip(&archive_path, &unpack_dir)?;
    } else {
        unpack_tar_gz(&archive_path, &unpack_dir)?;
    }

    let (payload_dir, owc_binary) = if target_triple.contains("apple-darwin") {
        let app = unpack_dir.join("Open Web Corpus.app");
        let owc = app.join("Contents/MacOS/owc");
        ensure!(
            app.is_dir() && owc.is_file(),
            "archive {archive_name} did not contain Open Web Corpus.app"
        );
        set_executable(&owc)?;
        (app, owc)
    } else if is_windows_target(target_triple) {
        let desktop_bin = unpack_dir.join("owc-desktop.exe");
        let owc = unpack_dir.join("owc.exe");
        ensure!(
            desktop_bin.is_file() && owc.is_file(),
            "archive {archive_name} did not contain owc-desktop.exe and owc.exe"
        );
        (unpack_dir, owc)
    } else {
        let desktop_bin = unpack_dir.join("owc-desktop");
        let owc = unpack_dir.join("owc");
        ensure!(
            desktop_bin.is_file() && owc.is_file(),
            "archive {archive_name} did not contain owc-desktop and owc"
        );
        set_executable(&desktop_bin)?;
        set_executable(&owc)?;
        (unpack_dir, owc)
    };

    verify_staged_version(&owc_binary, &target.to_string()).await?;
    if run_browser_install {
        run_staged_browser_install(&owc_binary, data_dir).await?;
    }
    let version = target.to_string();
    Ok(StagedDesktop {
        _dir: dir,
        payload_dir,
        owc_binary,
        url: source.tag_url(&version),
        version,
    })
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else if file_type.is_file() {
            fs::copy(&from, &to)?;
            let perms = fs::metadata(&from)?.permissions();
            fs::set_permissions(&to, perms)?;
        }
    }
    Ok(())
}

fn swap_staged_binary(
    temp: tempfile::NamedTempFile,
    dest: &Path,
    install_dir: &Path,
    stem: &str,
) -> Result<Option<PathBuf>> {
    let backup = if dest.exists() {
        let aside = unique_prefixed_path(install_dir, WINDOWS_BACKUP_PREFIX, stem);
        rename_with_retry(dest, &aside)
            .with_context(|| format!("could not move current {} aside", dest.display()))?;
        Some(aside)
    } else {
        None
    };
    if let Err(error) = temp.persist(dest) {
        if let Some(aside) = &backup {
            let _ = rename_with_retry(aside, dest);
        }
        return Err(error.error).with_context(|| format!("could not install {}", dest.display()));
    }
    Ok(backup)
}

fn rollback_binary(dest: &Path, backup: &Path, install_dir: &Path, stem: &str) {
    let trash = unique_prefixed_path(install_dir, WINDOWS_OLD_PREFIX, stem);
    if rename_with_retry(dest, &trash).is_ok() {
        let _ = rename_with_retry(backup, dest);
        let _ = fs::remove_file(&trash);
    }
}

fn install_windows_desktop(
    staged: &StagedDesktop,
    install_dir: &Path,
    exe_name: &str,
) -> Result<PathBuf> {
    install_windows_desktop_with(staged, install_dir, exe_name, swap_staged_binary)
}

fn install_windows_desktop_with<F>(
    staged: &StagedDesktop,
    install_dir: &Path,
    exe_name: &str,
    swap_desktop: F,
) -> Result<PathBuf>
where
    F: FnOnce(tempfile::NamedTempFile, &Path, &Path, &str) -> Result<Option<PathBuf>>,
{
    cleanup_old_update_files(install_dir);
    let staged_owc = staged.payload_dir.join("owc.exe");
    let staged_desktop = staged.payload_dir.join("owc-desktop.exe");
    ensure!(
        staged_owc.is_file() && staged_desktop.is_file(),
        "staged Windows desktop update is missing owc-desktop.exe or owc.exe"
    );

    let dest_owc = install_dir.join("owc.exe");
    let dest_desktop = install_dir.join(exe_name);
    ensure!(
        !dest_owc.is_dir(),
        "cannot replace directory {}",
        dest_owc.display()
    );
    ensure!(
        !dest_desktop.is_dir(),
        "cannot replace directory {}",
        dest_desktop.display()
    );

    let temp_owc = stage_temp_copy(&staged_owc, install_dir)?;
    let temp_desktop = stage_temp_copy(&staged_desktop, install_dir)?;

    for entry in fs::read_dir(&staged.payload_dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let lower = name.to_string_lossy().to_ascii_lowercase();
        if lower == "owc.exe" || lower == "owc-desktop.exe" {
            continue;
        }
        let from = entry.path();
        let to = install_dir.join(&name);
        if entry.file_type()?.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else if entry.file_type()?.is_file() {
            replace_file_in_place(&from, &to)?;
        }
    }

    let owc_backup = swap_staged_binary(temp_owc, &dest_owc, install_dir, "owc")?;

    let desktop_backup = match swap_desktop(temp_desktop, &dest_desktop, install_dir, "desktop") {
        Ok(backup) => backup,
        Err(error) => {
            if let Some(backup) = &owc_backup {
                rollback_binary(&dest_owc, backup, install_dir, "owc-rollback");
            }
            return Err(error);
        }
    };

    if let Some(backup) = owc_backup {
        let _ = fs::remove_file(backup);
    }
    if let Some(backup) = desktop_backup {
        let _ = fs::remove_file(backup);
    }
    Ok(dest_desktop)
}

pub fn install_staged_desktop(staged: &StagedDesktop, target: &DesktopInstall) -> Result<PathBuf> {
    if let DesktopInstall::WindowsDir {
        install_dir,
        exe_name,
    } = target
    {
        return install_windows_desktop(staged, install_dir, exe_name);
    }
    let dest = target.destination_dir();
    let parent = dest
        .parent()
        .ok_or_else(|| anyhow!("cannot determine parent directory for {}", dest.display()))?;
    let name = dest
        .file_name()
        .ok_or_else(|| anyhow!("cannot determine folder name for {}", dest.display()))?
        .to_string_lossy();
    let pid = std::process::id();
    let sibling_stage = parent.join(format!(".{name}.tmp.{pid}"));
    let sibling_backup = parent.join(format!(".{name}.old.{pid}"));
    let _ = fs::remove_dir_all(&sibling_stage);
    let _ = fs::remove_dir_all(&sibling_backup);

    if let Err(error) = copy_dir_recursive(&staged.payload_dir, &sibling_stage) {
        let _ = fs::remove_dir_all(&sibling_stage);
        return Err(error)
            .with_context(|| format!("could not stage update in {}", parent.display()));
    }
    if matches!(target, DesktopInstall::LinuxDir { .. }) {
        let _ = fs::write(
            sibling_stage.join(".owc-desktop-install"),
            b"open-web-corpus-desktop\n",
        );
    }

    let had_existing = dest.exists();
    if had_existing && let Err(error) = fs::rename(dest, &sibling_backup) {
        let _ = fs::remove_dir_all(&sibling_stage);
        return Err(error)
            .with_context(|| format!("could not move current installation {}", dest.display()));
    }

    if let Err(error) = fs::rename(&sibling_stage, dest) {
        let _ = fs::remove_dir_all(&sibling_stage);
        if had_existing {
            let _ = fs::rename(&sibling_backup, dest);
        }
        return Err(error)
            .with_context(|| format!("could not replace installation at {}", dest.display()));
    }

    if had_existing {
        let _ = fs::remove_dir_all(&sibling_backup);
    }
    Ok(target.relaunch_target())
}

#[cfg(unix)]
fn is_owc_version_output(text: &str) -> bool {
    let trimmed = text.trim_end_matches(['\r', '\n']);
    if trimmed.contains('\n') {
        return false;
    }
    let Some(rest) = trimmed.strip_prefix("owc ") else {
        return false;
    };
    parse_version(rest).is_ok()
}

#[cfg(unix)]
fn resolve_link_target(link: &Path) -> Option<PathBuf> {
    let raw = fs::read_link(link).ok()?;
    if raw.is_absolute() {
        Some(raw)
    } else {
        link.parent().map(|parent| parent.join(raw))
    }
}

#[cfg(unix)]
fn is_known_owc_desktop_target(target: &Path, expected: &Path) -> bool {
    if target == expected {
        return true;
    }
    if target
        .parent()
        .is_some_and(|dir| dir.join(".owc-desktop-install").is_file())
    {
        return true;
    }
    if let Some(record_path) = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
        .map(|data| data.join("open-web-corpus/desktop-install-path"))
        && let Ok(recorded) = fs::read_to_string(record_path)
        && let Some(root) = recorded.lines().next()
        && !root.is_empty()
    {
        let root_path = Path::new(root);
        let recorded_owc = if root.ends_with("/Open Web Corpus.app") {
            root_path.join("Contents/MacOS/owc")
        } else {
            root_path.join("owc")
        };
        if target == recorded_owc {
            return true;
        }
    }
    let text = target.to_string_lossy();
    text.ends_with("/Open Web Corpus.app/Contents/MacOS/owc")
}

#[cfg(unix)]
fn is_owc_path(path: &Path, expected: &Path) -> bool {
    if path.is_dir() {
        return false;
    }
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() {
        if resolve_link_target(path)
            .is_some_and(|target| is_known_owc_desktop_target(&target, expected))
        {
            return true;
        }
        if !path.exists() {
            return false;
        }
    }
    let version_ok = std::process::Command::new(path)
        .arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .is_ok_and(|output| {
            output.status.success()
                && is_owc_version_output(&String::from_utf8_lossy(&output.stdout))
        });
    if !version_ok {
        return false;
    }
    std::process::Command::new(path)
        .arg("--help")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .is_ok_and(|output| {
            output.status.success()
                && String::from_utf8_lossy(&output.stdout).contains("Open Web Corpus")
        })
}

#[cfg(unix)]
fn replace_symlink(target: &Path, link_path: &Path) -> Result<()> {
    let name = link_path
        .file_name()
        .ok_or_else(|| anyhow!("cannot determine file name for {}", link_path.display()))?
        .to_string_lossy();
    let temp = link_path.with_file_name(format!(".{name}.tmp.{}", std::process::id()));
    let _ = fs::remove_file(&temp);
    std::os::unix::fs::symlink(target, &temp)
        .with_context(|| format!("cannot create temporary link {}", temp.display()))?;
    if let Err(error) = fs::rename(&temp, link_path) {
        let _ = fs::remove_file(&temp);
        return Err(error).with_context(|| format!("cannot link {}", link_path.display()));
    }
    Ok(())
}

#[cfg(unix)]
pub fn sync_desktop_links(bin_dir: &Path, target: &DesktopInstall) -> Result<bool> {
    fs::create_dir_all(bin_dir).with_context(|| format!("cannot create {}", bin_dir.display()))?;
    if let DesktopInstall::LinuxDir { install_dir } = target {
        let launcher = bin_dir.join("open-web-corpus");
        let desktop_bin = install_dir.join("owc-desktop");
        let update_launcher = match fs::symlink_metadata(&launcher) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => true,
            Ok(meta) if meta.file_type().is_symlink() => resolve_link_target(&launcher)
                .is_some_and(|dest| dest.to_string_lossy().ends_with("/owc-desktop")),
            _ => false,
        };
        if update_launcher {
            replace_symlink(&desktop_bin, &launcher)?;
        }
    }

    let owc_link = bin_dir.join("owc");
    let bundled = target.bundled_owc_path();
    match fs::symlink_metadata(&owc_link) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            replace_symlink(&bundled, &owc_link)?;
            Ok(true)
        }
        Err(error) => Err(error).with_context(|| format!("cannot inspect {}", owc_link.display())),
        Ok(_) if is_owc_path(&owc_link, &bundled) => {
            replace_symlink(&bundled, &owc_link)?;
            Ok(true)
        }
        Ok(_) => Ok(false),
    }
}

#[cfg(not(unix))]
pub fn sync_desktop_links(_bin_dir: &Path, _target: &DesktopInstall) -> Result<bool> {
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn serve_mock(
        routes: Vec<(String, String, Vec<u8>)>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let routes = routes.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let Ok(n) = stream.read(&mut buf).await else {
                        return;
                    };
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("/");
                    if let Some((_, header, body)) = routes.iter().find(|(p, _, _)| p == path) {
                        let response_header =
                            header.replacen("\r\n\r\n", "\r\nConnection: close\r\n\r\n", 1);
                        let _ = stream.write_all(response_header.as_bytes()).await;
                        let _ = stream.write_all(body).await;
                    } else {
                        let _ = stream
                            .write_all(
                                b"HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
                            )
                            .await;
                    }
                    let _ = stream.shutdown().await;
                });
            }
        });
        (format!("http://{addr}/releases"), handle)
    }

    #[cfg(unix)]
    fn make_tar_gz(name: &str, content: &[u8]) -> Vec<u8> {
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        {
            let mut builder = tar::Builder::new(&mut gz);
            let mut header = tar::Header::new_gnu();
            header.set_size(content.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder.append_data(&mut header, name, content).unwrap();
            builder.finish().unwrap();
        }
        gz.finish().unwrap()
    }

    fn make_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let cursor = io::Cursor::new(Vec::new());
        let mut writer = zip::ZipWriter::new(cursor);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, content) in entries {
            writer.start_file(*name, options).unwrap();
            writer.write_all(content).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    #[test]
    fn windows_archive_names_and_zip_unpack_reject_unsafe_paths_and_symlinks() {
        assert_eq!(
            cli_archive_name("x86_64-pc-windows-msvc"),
            "owc-x86_64-pc-windows-msvc.zip"
        );
        assert_eq!(
            desktop_archive_name("x86_64-pc-windows-msvc"),
            "open-web-corpus-desktop-x86_64-pc-windows-msvc.zip"
        );
        assert_eq!(
            cli_archive_name("x86_64-unknown-linux-gnu"),
            "owc-x86_64-unknown-linux-gnu.tar.gz"
        );

        let dir = TempDir::new().unwrap();
        let good_zip = dir.path().join("good.zip");
        fs::write(
            &good_zip,
            make_zip(&[("owc.exe", b"MZ-new"), ("nested/LICENSE", b"MIT\n")]),
        )
        .unwrap();
        let out = dir.path().join("out");
        fs::create_dir_all(&out).unwrap();
        unpack_zip(&good_zip, &out).unwrap();
        assert_eq!(fs::read(out.join("owc.exe")).unwrap(), b"MZ-new");
        assert_eq!(fs::read(out.join("nested/LICENSE")).unwrap(), b"MIT\n");

        let traversal_zip = dir.path().join("traversal.zip");
        fs::write(&traversal_zip, make_zip(&[("../escape.txt", b"bad")])).unwrap();
        let bad_out = dir.path().join("bad-out");
        fs::create_dir_all(&bad_out).unwrap();
        let err = unpack_zip(&traversal_zip, &bad_out).unwrap_err();
        assert!(err.to_string().contains("unsafe path"), "{err}");

        let symlink_zip = dir.path().join("symlink.zip");
        let cursor = io::Cursor::new(Vec::new());
        let mut writer = zip::ZipWriter::new(cursor);
        writer
            .add_symlink("link", "target", zip::write::SimpleFileOptions::default())
            .unwrap();
        fs::write(&symlink_zip, writer.finish().unwrap().into_inner()).unwrap();
        let sym_out = dir.path().join("sym-out");
        fs::create_dir_all(&sym_out).unwrap();
        let err = unpack_zip(&symlink_zip, &sym_out).unwrap_err();
        assert!(err.to_string().contains("unsupported link"), "{err}");
    }

    #[tokio::test]
    async fn check_for_update_resolves_redirect_and_caches() {
        let (base, server) = serve_mock(vec![(
            "/releases/latest".into(),
            "HTTP/1.1 302 Found\r\nLocation: /releases/tag/v0.2.0\r\nContent-Length: 0\r\n\r\n"
                .into(),
            Vec::new(),
        )])
        .await;
        let source = ReleaseSource::new(&base);
        let dir = TempDir::new().unwrap();

        let outcome = check_for_update(&source, "0.1.20", Some(dir.path()))
            .await
            .unwrap();
        assert_eq!(
            outcome,
            CheckOutcome::UpdateAvailable {
                current: "0.1.20".into(),
                latest: ReleaseInfo {
                    version: "0.2.0".into(),
                    url: format!("{base}/tag/v0.2.0"),
                },
            }
        );

        let cached = cached_update(dir.path(), "0.1.20", now_unix_secs()).unwrap();
        assert_eq!(cached.version, "0.2.0");
        assert!(cached_update(dir.path(), "0.2.0", now_unix_secs()).is_none());

        let up_to_date = check_for_update(&source, "0.2.0", None).await.unwrap();
        assert_eq!(
            up_to_date,
            CheckOutcome::UpToDate {
                current: "0.2.0".into(),
                latest: "0.2.0".into(),
            }
        );

        let ahead = check_for_update(&source, "0.3.0", None).await.unwrap();
        assert_eq!(
            ahead,
            CheckOutcome::Ahead {
                current: "0.3.0".into(),
                latest: "0.2.0".into(),
            }
        );

        server.abort();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stage_cli_verifies_checksum_version_and_replaces() {
        let script = b"#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 'owc 0.2.0'; exit 0; fi\nexit 0\n";
        let archive = make_tar_gz("owc", script);
        let digest = hex_lower(&Sha256::digest(&archive));
        let target = current_target().unwrap();
        let archive_name = cli_archive_name(target);
        let sums = format!("{digest}  {archive_name}\n");

        let (base, server) = serve_mock(vec![
            (
                "/releases/download/v0.2.0/SHA256SUMS.txt".into(),
                format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", sums.len()),
                sums.into_bytes(),
            ),
            (
                format!("/releases/download/v0.2.0/{archive_name}"),
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                    archive.len()
                ),
                archive,
            ),
        ])
        .await;

        let source = ReleaseSource::new(&base);
        let staged = stage_cli(&source, "0.1.20", "0.2.0", target, None, false)
            .await
            .unwrap();
        assert_eq!(staged.version, "0.2.0");

        let install_dir = TempDir::new().unwrap();
        let installed = install_dir.path().join("owc");
        fs::write(&installed, b"#!/bin/sh\necho 'owc 0.1.20'\n").unwrap();
        set_executable(&installed).unwrap();

        replace_executable(&staged.binary, Some(&installed)).unwrap();
        let out = std::process::Command::new(&installed)
            .arg("--version")
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "owc 0.2.0");

        server.abort();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stage_cli_rejects_bad_checksum_downgrade_and_wrong_version() {
        let wrong_script = b"#!/bin/sh\necho 'owc 0.1.99'\n";
        let archive = make_tar_gz("owc", wrong_script);
        let digest = hex_lower(&Sha256::digest(&archive));
        let target = current_target().unwrap();
        let archive_name = cli_archive_name(target);
        let bad_sums = format!("{}  {archive_name}\n", "0".repeat(64));
        let good_sums = format!("{digest}  {archive_name}\n");

        let (base_bad, server_bad) = serve_mock(vec![
            (
                "/releases/download/v0.2.0/SHA256SUMS.txt".into(),
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                    bad_sums.len()
                ),
                bad_sums.into_bytes(),
            ),
            (
                format!("/releases/download/v0.2.0/{archive_name}"),
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                    archive.len()
                ),
                archive.clone(),
            ),
        ])
        .await;
        let err = stage_cli(
            &ReleaseSource::new(&base_bad),
            "0.1.20",
            "0.2.0",
            target,
            None,
            false,
        )
        .await
        .err()
        .unwrap();
        assert!(err.to_string().contains("checksum mismatch"), "{err}");
        server_bad.abort();

        let (base_mismatch, server_mismatch) = serve_mock(vec![
            (
                "/releases/download/v0.2.0/SHA256SUMS.txt".into(),
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                    good_sums.len()
                ),
                good_sums.into_bytes(),
            ),
            (
                format!("/releases/download/v0.2.0/{archive_name}"),
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                    archive.len()
                ),
                archive,
            ),
        ])
        .await;
        let err = stage_cli(
            &ReleaseSource::new(&base_mismatch),
            "0.1.20",
            "0.2.0",
            target,
            None,
            false,
        )
        .await
        .err()
        .unwrap();
        assert!(err.to_string().contains("reported `owc 0.1.99`"), "{err}");

        let downgrade = stage_cli(
            &ReleaseSource::new(&base_mismatch),
            "0.2.0",
            "0.1.20",
            target,
            None,
            false,
        )
        .await
        .err()
        .unwrap();
        assert!(
            downgrade.to_string().contains("refusing to install"),
            "{downgrade}"
        );
        server_mismatch.abort();
    }

    #[test]
    fn install_target_guard_rejects_dev_and_desktop_builds() {
        let dir = TempDir::new().unwrap();
        let dev_dir = dir.path().join("target/debug");
        fs::create_dir_all(&dev_dir).unwrap();
        let dev_bin = dev_dir.join("owc");
        fs::write(&dev_bin, b"").unwrap();
        let err = check_cli_install_target(&dev_bin).unwrap_err();
        assert!(err.to_string().contains("development build"), "{err}");

        let desktop_dir = dir.path().join("desktop-install");
        fs::create_dir_all(&desktop_dir).unwrap();
        let bundled = desktop_dir.join("owc");
        fs::write(&bundled, b"").unwrap();
        fs::write(desktop_dir.join("owc-desktop"), b"").unwrap();
        let err = check_cli_install_target(&bundled).unwrap_err();
        assert!(err.to_string().contains("desktop app"), "{err}");

        let standalone_dir = dir.path().join("bin");
        fs::create_dir_all(&standalone_dir).unwrap();
        let standalone = standalone_dir.join("owc");
        fs::write(&standalone, b"").unwrap();
        assert!(check_cli_install_target(&standalone).is_ok());

        let app_macos = dir.path().join("Open Web Corpus.app/Contents/MacOS");
        fs::create_dir_all(&app_macos).unwrap();
        let app_bin = app_macos.join("owc-desktop");
        fs::write(&app_bin, b"").unwrap();
        assert!(matches!(
            check_desktop_install_target(&app_bin).unwrap(),
            DesktopInstall::MacApp { .. }
        ));

        #[cfg(not(windows))]
        assert!(matches!(
            check_desktop_install_target(&desktop_dir.join("owc-desktop")).unwrap(),
            DesktopInstall::LinuxDir { .. }
        ));

        let win_dir = dir.path().join("Open Web Corpus");
        fs::create_dir_all(&win_dir).unwrap();
        let win_owc = win_dir.join("owc.exe");
        let win_desktop = win_dir.join("owc-desktop.exe");
        fs::write(&win_owc, b"").unwrap();
        fs::write(&win_desktop, b"").unwrap();
        let err = check_cli_install_target(&win_owc).unwrap_err();
        assert!(err.to_string().contains("desktop app"), "{err}");
        let win_install = check_desktop_install_target(&win_desktop).unwrap();
        assert_eq!(
            win_install,
            DesktopInstall::WindowsDir {
                install_dir: canonical_install_path(&win_dir),
                exe_name: "owc-desktop.exe".into(),
            }
        );
        assert_eq!(
            win_install.bundled_owc_path(),
            win_install.destination_dir().join("owc.exe")
        );
        assert_eq!(
            win_install.relaunch_target(),
            win_install.destination_dir().join("owc-desktop.exe")
        );
    }

    #[test]
    fn windows_desktop_install_updates_files_and_rolls_back_owc_when_desktop_replace_fails() {
        let root = TempDir::new().unwrap();
        let install_dir = root.path().join("Open Web Corpus");
        let payload_dir = root.path().join("payload");
        fs::create_dir_all(&install_dir).unwrap();
        fs::create_dir_all(&payload_dir).unwrap();
        fs::write(install_dir.join("owc.exe"), b"old-owc").unwrap();
        fs::write(install_dir.join("owc-desktop.exe"), b"old-desktop").unwrap();
        fs::write(payload_dir.join("owc.exe"), b"new-owc").unwrap();
        fs::write(payload_dir.join("owc-desktop.exe"), b"new-desktop").unwrap();
        fs::write(payload_dir.join("LICENSE"), b"MIT\n").unwrap();

        let staged = StagedDesktop {
            _dir: TempDir::new().unwrap(),
            payload_dir: payload_dir.clone(),
            owc_binary: payload_dir.join("owc.exe"),
            version: "0.2.0".into(),
            url: "https://example.test/v0.2.0".into(),
        };
        let target = DesktopInstall::WindowsDir {
            install_dir: install_dir.clone(),
            exe_name: "owc-desktop.exe".into(),
        };
        let relaunch = install_staged_desktop(&staged, &target).unwrap();
        assert_eq!(relaunch, install_dir.join("owc-desktop.exe"));
        assert_eq!(fs::read(install_dir.join("owc.exe")).unwrap(), b"new-owc");
        assert_eq!(
            fs::read(install_dir.join("owc-desktop.exe")).unwrap(),
            b"new-desktop"
        );
        assert_eq!(fs::read(install_dir.join("LICENSE")).unwrap(), b"MIT\n");

        fs::write(install_dir.join("owc.exe"), b"keep-owc").unwrap();
        fs::write(install_dir.join("owc-desktop.exe"), b"keep-desktop").unwrap();
        let err =
            install_windows_desktop_with(&staged, &install_dir, "owc-desktop.exe", |_, _, _, _| {
                bail!("simulated desktop swap failure")
            })
            .unwrap_err();
        assert!(err.to_string().contains("simulated desktop swap failure"));
        assert_eq!(fs::read(install_dir.join("owc.exe")).unwrap(), b"keep-owc");
        assert_eq!(
            fs::read(install_dir.join("owc-desktop.exe")).unwrap(),
            b"keep-desktop"
        );

        fs::remove_file(install_dir.join("owc-desktop.exe")).unwrap();
        fs::create_dir(install_dir.join("owc-desktop.exe")).unwrap();
        let err = install_staged_desktop(&staged, &target).unwrap_err();
        assert!(
            err.to_string().contains("cannot replace directory"),
            "{err}"
        );
        assert_eq!(fs::read(install_dir.join("owc.exe")).unwrap(), b"keep-owc");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stage_and_install_desktop_swaps_atomically() {
        let owc_script = b"#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 'owc 0.2.0'; exit 0; fi\nexit 0\n";
        let desktop_script = b"#!/bin/sh\necho 'desktop 0.2.0'\n";
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        {
            let mut builder = tar::Builder::new(&mut gz);
            for (name, content) in [
                ("owc", &owc_script[..]),
                ("owc-desktop", &desktop_script[..]),
            ] {
                let mut header = tar::Header::new_gnu();
                header.set_size(content.len() as u64);
                header.set_mode(0o755);
                header.set_cksum();
                builder.append_data(&mut header, name, content).unwrap();
            }
            builder.finish().unwrap();
        }
        let archive = gz.finish().unwrap();
        let digest = hex_lower(&Sha256::digest(&archive));
        let triple = "x86_64-unknown-linux-gnu";
        let archive_name = desktop_archive_name(triple);
        let sums = format!("{digest}  {archive_name}\n");

        let (base, server) = serve_mock(vec![
            (
                "/releases/download/v0.2.0/SHA256SUMS.txt".into(),
                format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", sums.len()),
                sums.into_bytes(),
            ),
            (
                format!("/releases/download/v0.2.0/{archive_name}"),
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                    archive.len()
                ),
                archive,
            ),
        ])
        .await;

        let staged = stage_desktop(
            &ReleaseSource::new(&base),
            "0.1.20",
            "0.2.0",
            triple,
            None,
            false,
        )
        .await
        .unwrap();

        let root = TempDir::new().unwrap();
        let install_dir = root.path().join("open-web-corpus");
        fs::create_dir_all(&install_dir).unwrap();
        fs::write(install_dir.join("owc"), b"old").unwrap();
        fs::write(install_dir.join("owc-desktop"), b"old").unwrap();

        let target = check_desktop_install_target(&install_dir.join("owc-desktop")).unwrap();
        let relaunch = install_staged_desktop(&staged, &target).unwrap();
        assert_eq!(relaunch, install_dir.join("owc-desktop"));
        let out = std::process::Command::new(install_dir.join("owc"))
            .arg("--version")
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "owc 0.2.0");

        server.abort();
    }

    #[cfg(unix)]
    #[test]
    fn sync_desktop_links_replaces_owc_and_protects_unrelated_programs() {
        let root = TempDir::new().unwrap();
        let bin_dir = root.path().join("bin");
        let desktop_dir = root.path().join("lib/open-web-corpus");
        fs::create_dir_all(&desktop_dir).unwrap();
        fs::write(desktop_dir.join("owc"), b"#!/bin/sh\necho 'owc 0.2.0'\n").unwrap();
        fs::write(desktop_dir.join("owc-desktop"), b"#!/bin/sh\nexit 0\n").unwrap();
        set_executable(&desktop_dir.join("owc")).unwrap();
        set_executable(&desktop_dir.join("owc-desktop")).unwrap();
        let install = DesktopInstall::LinuxDir {
            install_dir: desktop_dir.clone(),
        };

        assert!(sync_desktop_links(&bin_dir, &install).unwrap());
        assert_eq!(
            fs::read_link(bin_dir.join("owc")).unwrap(),
            desktop_dir.join("owc")
        );
        assert_eq!(
            fs::read_link(bin_dir.join("open-web-corpus")).unwrap(),
            desktop_dir.join("owc-desktop")
        );

        fs::remove_file(bin_dir.join("owc")).unwrap();
        fs::write(
            bin_dir.join("owc"),
            b"#!/bin/sh\ncase \"$1\" in --version) echo 'owc 0.1.9';; --help) echo 'Open Web Corpus';; esac\n",
        )
        .unwrap();
        set_executable(&bin_dir.join("owc")).unwrap();
        assert!(sync_desktop_links(&bin_dir, &install).unwrap());
        assert_eq!(
            fs::read_link(bin_dir.join("owc")).unwrap(),
            desktop_dir.join("owc")
        );

        fs::remove_file(bin_dir.join("owc")).unwrap();
        let old_desktop = root.path().join("old/custom-desktop");
        fs::create_dir_all(&old_desktop).unwrap();
        fs::write(
            old_desktop.join(".owc-desktop-install"),
            b"open-web-corpus-desktop\n",
        )
        .unwrap();
        std::os::unix::fs::symlink(old_desktop.join("owc"), bin_dir.join("owc")).unwrap();
        assert!(sync_desktop_links(&bin_dir, &install).unwrap());
        assert_eq!(
            fs::read_link(bin_dir.join("owc")).unwrap(),
            desktop_dir.join("owc")
        );

        let unrelated_dir = root.path().join("src/open-web-corpus");
        fs::create_dir_all(&unrelated_dir).unwrap();
        fs::write(
            unrelated_dir.join("owc"),
            b"#!/bin/sh\ncase \"$1\" in --version) echo 'owc 1.2.3';; --help) echo 'Usage: owc';; esac\n",
        )
        .unwrap();
        set_executable(&unrelated_dir.join("owc")).unwrap();
        fs::remove_file(bin_dir.join("owc")).unwrap();
        std::os::unix::fs::symlink(unrelated_dir.join("owc"), bin_dir.join("owc")).unwrap();
        assert!(!sync_desktop_links(&bin_dir, &install).unwrap());
        assert_eq!(
            fs::read_link(bin_dir.join("owc")).unwrap(),
            unrelated_dir.join("owc")
        );

        for fake_unrelated in [
            &b"#!/bin/sh\necho 'other-tool 1.0'\n"[..],
            &b"#!/bin/sh\ncase \"$1\" in --version) echo 'owc 1.2.3';; --help) echo 'Usage: owc [files]';; esac\n"[..],
        ] {
            fs::remove_file(bin_dir.join("owc")).unwrap();
            fs::write(bin_dir.join("owc"), fake_unrelated).unwrap();
            set_executable(&bin_dir.join("owc")).unwrap();
            assert!(!sync_desktop_links(&bin_dir, &install).unwrap());
            assert!(
                !fs::symlink_metadata(bin_dir.join("owc"))
                    .unwrap()
                    .file_type()
                    .is_symlink()
            );
        }
    }
}
