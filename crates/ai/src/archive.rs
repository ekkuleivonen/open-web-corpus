use std::fs::{self, File};
use std::io::{self, Read, Seek, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};

pub const CLAUDE_ACP_VERSION: &str = "0.118.1";
pub const ANTIGRAVITY_ACP_VERSION: &str = "1.5.32";
const DOWNLOAD_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_DOWNLOAD_BYTES: u64 = 500 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArchiveKind {
    TarGz,
    Zip,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveSpec {
    pub url: String,
    pub sha256: String,
    pub binary_name: String,
    pub kind: ArchiveKind,
}

pub fn claude_acp_spec() -> Option<ArchiveSpec> {
    let (file, sha256, kind) = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => (
            "claude-agent-acp-linux-x64.tar.gz",
            "803c87cf98d0b4e2b2ac14bf7d29b8c95618df77f6be6bf6b6d1170ec6b568d3",
            ArchiveKind::TarGz,
        ),
        ("linux", "aarch64") => (
            "claude-agent-acp-linux-arm64.tar.gz",
            "fe94ba58d0057920098b038c367af9ccf8bdc129cdaaf4f158876b22a54907bb",
            ArchiveKind::TarGz,
        ),
        ("macos", "aarch64") => (
            "claude-agent-acp-darwin-arm64.zip",
            "70b58429c886114e06c808ae7f3fa5367999920d2859eceaff6321aa431cabf0",
            ArchiveKind::Zip,
        ),
        ("macos", "x86_64") => (
            "claude-agent-acp-darwin-x64.zip",
            "e3a36cbbeb9bd322ece5c8acd032a07858ad50a3a2f6b26a796caf1d8d7c54a5",
            ArchiveKind::Zip,
        ),
        _ => return None,
    };
    Some(ArchiveSpec {
        url: format!(
            "https://github.com/agentclientprotocol/claude-agent-acp/releases/download/v{CLAUDE_ACP_VERSION}/{file}"
        ),
        sha256: sha256.to_owned(),
        binary_name: "claude-agent-acp".to_owned(),
        kind,
    })
}

pub fn antigravity_acp_spec() -> Option<ArchiveSpec> {
    let (path, sha256) = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => (
            "linux-x64/cli_linux_x64.tar.gz",
            "e27ebe5049e0dd31d5d7340ac02375e15cacc892e879050343ad2446ffb35a5b",
        ),
        ("linux", "aarch64") => (
            "linux-arm/cli_linux_arm64.tar.gz",
            "81645d3773b58e47a172b714110cc86ac98ff3533d60bd6169b736234817fa32",
        ),
        ("macos", "aarch64") => (
            "darwin-arm/cli_mac_arm64.tar.gz",
            "635d63a0ef40890a9f5ed2079278925e3de568ae543e777309ead23b33699c82",
        ),
        ("macos", "x86_64") => (
            "darwin-x64/cli_mac_x64.tar.gz",
            "788ffe1d0044d2b927a3764d51abbc60d2a03cb45882489d4f149dfd473db992",
        ),
        _ => return None,
    };
    Some(ArchiveSpec {
        url: format!(
            "https://storage.googleapis.com/antigravity-public/antigravity-cli/{ANTIGRAVITY_ACP_VERSION}-6473668667244544/{path}"
        ),
        sha256: sha256.to_owned(),
        binary_name: "antigravity".to_owned(),
        kind: ArchiveKind::TarGz,
    })
}

pub(crate) fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    meta.is_file() && meta.permissions().mode() & 0o111 != 0
}

pub(crate) fn is_verified_cached_binary(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    meta.is_file() && meta.permissions().mode() & 0o111 != 0
}

pub(crate) fn ensure_private_dir(path: &Path) -> Result<(), String> {
    fs::create_dir_all(path).map_err(|error| format!("creating {}: {error}", path.display()))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
        .map_err(|error| format!("setting permissions on {}: {error}", path.display()))?;
    Ok(())
}

pub fn safe_relative_path(path: &Path) -> Result<PathBuf, String> {
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("unsafe path in archive: {}", path.display()));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err("empty path in archive".into());
    }
    Ok(clean)
}

fn verify_sha256(file: &mut File, expected_hex: &str) -> Result<(), String> {
    file.rewind()
        .map_err(|error| format!("rewinding downloaded archive: {error}"))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|error| format!("hashing downloaded archive: {error}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut actual = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut actual, "{byte:02x}");
    }
    if !actual.eq_ignore_ascii_case(expected_hex) {
        return Err(format!(
            "archive checksum mismatch: expected {expected_hex}, got {actual}"
        ));
    }
    Ok(())
}

fn extract_archive(file: &mut File, dest: &Path, kind: ArchiveKind) -> Result<(), String> {
    file.rewind()
        .map_err(|error| format!("rewinding archive for extraction: {error}"))?;
    match kind {
        ArchiveKind::TarGz => {
            let mut tar = tar::Archive::new(GzDecoder::new(file));
            let entries = tar
                .entries()
                .map_err(|error| format!("reading tar archive: {error}"))?;
            for entry in entries {
                let mut entry = entry.map_err(|error| format!("reading tar entry: {error}"))?;
                let raw_path = entry
                    .path()
                    .map_err(|error| format!("reading tar entry path: {error}"))?;
                let rel = safe_relative_path(&raw_path)?;
                let target = dest.join(&rel);
                if entry.header().entry_type().is_dir() {
                    fs::create_dir_all(&target)
                        .map_err(|error| format!("creating {}: {error}", target.display()))?;
                    continue;
                }
                if !entry.header().entry_type().is_file() {
                    continue;
                }
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent)
                        .map_err(|error| format!("creating {}: {error}", parent.display()))?;
                }
                let mut out = File::create(&target)
                    .map_err(|error| format!("creating {}: {error}", target.display()))?;
                io::copy(&mut entry, &mut out)
                    .map_err(|error| format!("extracting {}: {error}", target.display()))?;
                let mode = entry.header().mode().unwrap_or(0o644) & 0o777;
                fs::set_permissions(&target, fs::Permissions::from_mode(mode)).map_err(
                    |error| format!("setting permissions on {}: {error}", target.display()),
                )?;
            }
            Ok(())
        }
        ArchiveKind::Zip => {
            let mut zip = zip::ZipArchive::new(file)
                .map_err(|error| format!("reading zip archive: {error}"))?;
            for idx in 0..zip.len() {
                let mut entry = zip
                    .by_index(idx)
                    .map_err(|error| format!("reading zip entry: {error}"))?;
                let Some(enclosed) = entry.enclosed_name() else {
                    return Err(format!("unsafe path in zip archive: {:?}", entry.name()));
                };
                let rel = safe_relative_path(&enclosed)?;
                let target = dest.join(&rel);
                if entry.is_dir() {
                    fs::create_dir_all(&target)
                        .map_err(|error| format!("creating {}: {error}", target.display()))?;
                    continue;
                }
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent)
                        .map_err(|error| format!("creating {}: {error}", parent.display()))?;
                }
                let mut out = File::create(&target)
                    .map_err(|error| format!("creating {}: {error}", target.display()))?;
                io::copy(&mut entry, &mut out)
                    .map_err(|error| format!("extracting {}: {error}", target.display()))?;
                if let Some(mode) = entry.unix_mode() {
                    fs::set_permissions(&target, fs::Permissions::from_mode(mode & 0o777))
                        .map_err(|error| {
                            format!("setting permissions on {}: {error}", target.display())
                        })?;
                }
            }
            Ok(())
        }
    }
}

pub async fn ensure_cached_binary(cache_dir: &Path, spec: &ArchiveSpec) -> Result<PathBuf, String> {
    let binary_path = cache_dir.join(&spec.binary_name);
    if is_verified_cached_binary(&binary_path) {
        return Ok(binary_path);
    }
    let parent = cache_dir
        .parent()
        .ok_or_else(|| format!("invalid cache path {}", cache_dir.display()))?;
    ensure_private_dir(parent)?;

    let mut archive_tmp = tempfile::NamedTempFile::new_in(parent)
        .map_err(|error| format!("creating temporary download file: {error}"))?;

    let http = reqwest::Client::builder()
        .connect_timeout(DOWNLOAD_CONNECT_TIMEOUT)
        .timeout(DOWNLOAD_TIMEOUT)
        .build()
        .map_err(|error| format!("building HTTP client: {error}"))?;
    let mut response = http
        .get(&spec.url)
        .send()
        .await
        .map_err(|error| format!("downloading {}: {error}", spec.url))?;
    if !response.status().is_success() {
        return Err(format!(
            "downloading {} failed with HTTP {}",
            spec.url,
            response.status()
        ));
    }
    if let Some(len) = response.content_length()
        && len > MAX_DOWNLOAD_BYTES
    {
        return Err(format!(
            "download exceeds maximum allowed size ({len} bytes > {MAX_DOWNLOAD_BYTES} bytes)"
        ));
    }
    let mut written = 0u64;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| format!("reading download stream: {error}"))?
    {
        written = written.saturating_add(chunk.len() as u64);
        if written > MAX_DOWNLOAD_BYTES {
            return Err(format!(
                "download exceeded maximum allowed size ({MAX_DOWNLOAD_BYTES} bytes)"
            ));
        }
        archive_tmp
            .as_file_mut()
            .write_all(&chunk)
            .map_err(|error| format!("writing download: {error}"))?;
    }
    archive_tmp
        .as_file_mut()
        .flush()
        .map_err(|error| format!("flushing download: {error}"))?;

    verify_sha256(archive_tmp.as_file_mut(), &spec.sha256)?;

    let stage = tempfile::Builder::new()
        .prefix("stage-")
        .tempdir_in(parent)
        .map_err(|error| format!("creating staging directory: {error}"))?;
    fs::set_permissions(stage.path(), fs::Permissions::from_mode(0o700))
        .map_err(|error| format!("setting permissions on staging directory: {error}"))?;
    extract_archive(archive_tmp.as_file_mut(), stage.path(), spec.kind)?;

    let staged_binary = stage.path().join(&spec.binary_name);
    if !staged_binary.is_file() {
        return Err(format!(
            "downloaded archive did not contain {}",
            spec.binary_name
        ));
    }
    fs::set_permissions(&staged_binary, fs::Permissions::from_mode(0o755))
        .map_err(|error| format!("setting executable permission: {error}"))?;

    let stage_path = stage.keep();
    if let Err(error) = fs::rename(&stage_path, cache_dir) {
        let _ = fs::remove_dir_all(&stage_path);
        if is_verified_cached_binary(&binary_path) {
            return Ok(binary_path);
        }
        return Err(format!(
            "installing bridge into {}: {error}",
            cache_dir.display()
        ));
    }
    Ok(binary_path)
}
