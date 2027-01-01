use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
#[cfg(unix)]
use std::io::Read;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::{Command, Stdio};
#[cfg(unix)]
use std::sync::{Mutex, OnceLock, mpsc};
#[cfg(unix)]
use std::time::{Duration, Instant};

#[cfg(unix)]
const LOGIN_SHELL_TIMEOUT: Duration = Duration::from_secs(3);
#[cfg(unix)]
const LAUNCHCTL_TIMEOUT: Duration = Duration::from_secs(2);
#[cfg(unix)]
const PATH_MARKER_START: &str = "__OWC_PATH_START__";
#[cfg(unix)]
const PATH_MARKER_END: &str = "__OWC_PATH_END__";
#[cfg(unix)]
const MAX_PROBE_BYTES: usize = 256 * 1024;

#[cfg(unix)]
#[derive(Default)]
struct PathCacheState {
    generation: u64,
    value: Option<Option<OsString>>,
}

#[cfg(unix)]
static CACHED_LOGIN_PATH: OnceLock<Mutex<PathCacheState>> = OnceLock::new();
#[cfg(unix)]
static PROBE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

#[cfg(unix)]
fn cache() -> &'static Mutex<PathCacheState> {
    CACHED_LOGIN_PATH.get_or_init(|| Mutex::new(PathCacheState::default()))
}

#[cfg(unix)]
fn probe_lock() -> &'static Mutex<()> {
    PROBE_LOCK.get_or_init(|| Mutex::new(()))
}

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[cfg(windows)]
pub(crate) fn cli_command(program: &Path) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(program);
    command.creation_flags(CREATE_NO_WINDOW);
    command
}

#[cfg(not(windows))]
pub(crate) fn cli_command(program: &Path) -> tokio::process::Command {
    tokio::process::Command::new(program)
}

#[cfg(unix)]
pub(crate) fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    meta.is_file() && meta.permissions().mode() & 0o111 != 0
}

#[cfg(windows)]
pub(crate) fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    path.extension().and_then(OsStr::to_str).is_some_and(|ext| {
        let ext = ext.to_ascii_lowercase();
        matches!(ext.as_str(), "exe" | "cmd" | "bat" | "com")
    })
}

pub(crate) fn resolve_executable_path(path: &Path) -> Option<PathBuf> {
    if is_executable_file(path) {
        return Some(path.to_path_buf());
    }
    #[cfg(windows)]
    if path.extension().is_none() {
        for ext in [".exe", ".cmd", ".bat", ".com"] {
            let mut raw = path.as_os_str().to_os_string();
            raw.push(ext);
            let candidate = PathBuf::from(raw);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(unix)]
pub(crate) fn ensure_private_dir(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    fs::create_dir_all(path).map_err(|error| format!("creating {}: {error}", path.display()))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
        .map_err(|error| format!("setting permissions on {}: {error}", path.display()))?;
    Ok(())
}

#[cfg(not(unix))]
pub(crate) fn ensure_private_dir(path: &Path) -> Result<(), String> {
    fs::create_dir_all(path).map_err(|error| format!("creating {}: {error}", path.display()))
}

pub(crate) fn private_tempdir(
    prefix: &str,
    parent: Option<&Path>,
) -> io::Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(prefix);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    match parent {
        Some(dir) => builder.tempdir_in(dir),
        None => builder.tempdir(),
    }
}

#[cfg(unix)]
pub(crate) fn restrict_private_file(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
pub(crate) fn restrict_private_file(_path: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn run_with_timeout(
    program: &str,
    args: &[&str],
    timeout: Duration,
    stop_marker: Option<&str>,
) -> Option<String> {
    use std::os::unix::process::CommandExt;
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut chunk = [0u8; 4096];
        loop {
            match stdout.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    if tx.send(chunk[..n].to_vec()).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });

    let deadline = Instant::now() + timeout;
    let mut buf = Vec::new();
    let mut saw_eof = false;
    let mut saw_marker = false;

    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match rx.recv_timeout(remaining) {
            Ok(chunk) => {
                let keep = MAX_PROBE_BYTES.saturating_sub(buf.len()).min(chunk.len());
                buf.extend_from_slice(&chunk[..keep]);
                if let Some(marker) = stop_marker
                    && let Ok(text) = std::str::from_utf8(&buf)
                    && text.contains(marker)
                {
                    saw_marker = true;
                    break;
                }
                if buf.len() >= MAX_PROBE_BYTES {
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                saw_eof = true;
                break;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                break;
            }
        }
    }

    let mut exited_ok = false;
    let wait_deadline = Instant::now()
        + Duration::from_millis(200).min(deadline.saturating_duration_since(Instant::now()));
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                exited_ok = status.success();
                break;
            }
            Ok(None) => {
                if Instant::now() >= wait_deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
        }
    }

    if !saw_marker && !(saw_eof && exited_ok) {
        return None;
    }
    String::from_utf8(buf).ok()
}

#[cfg(unix)]
fn shell_capture_command(shell: &str) -> String {
    let base = Path::new(shell)
        .file_name()
        .and_then(OsStr::to_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    if base == "fish" {
        format!(
            "printf '%s\\n' '{PATH_MARKER_START}'; string join ':' $PATH; printf '%s\\n' '{PATH_MARKER_END}'"
        )
    } else if base.starts_with("nu") {
        format!(
            "print '{PATH_MARKER_START}'; print ($env.PATH | str join ':'); print '{PATH_MARKER_END}'"
        )
    } else {
        format!(
            "printf '%s\\n' '{PATH_MARKER_START}'; printf '%s\\n' \"$PATH\"; printf '%s\\n' '{PATH_MARKER_END}'"
        )
    }
}

#[cfg(unix)]
fn extract_marked_path(output: &str) -> Option<OsString> {
    let start = output.find(PATH_MARKER_START)? + PATH_MARKER_START.len();
    let rest = &output[start..];
    let rest = rest
        .strip_prefix("\r\n")
        .or_else(|| rest.strip_prefix('\n'))?;
    let end = rest.find(PATH_MARKER_END)?;
    let value = rest[..end].trim_end_matches(['\r', '\n']);
    if value.is_empty() {
        return None;
    }
    Some(OsString::from(value))
}

#[cfg(unix)]
fn login_shell_candidates() -> Vec<String> {
    let mut candidates = Vec::new();
    if let Ok(shell) = std::env::var("SHELL") {
        let trimmed = shell.trim();
        if !trimmed.is_empty() {
            candidates.push(trimmed.to_owned());
        }
    }
    let fallback = if cfg!(target_os = "macos") {
        "/bin/zsh"
    } else {
        "/bin/bash"
    };
    if !candidates.iter().any(|c| c == fallback) {
        candidates.push(fallback.to_owned());
    }
    candidates
}

#[cfg(unix)]
fn probe_shell(shell: &str, timeout: Duration) -> Option<OsString> {
    if !is_executable_file(Path::new(shell)) {
        return None;
    }
    let command = shell_capture_command(shell);
    let output = run_with_timeout(shell, &["-ilc", &command], timeout, Some(PATH_MARKER_END))?;
    extract_marked_path(&output)
}

#[cfg(unix)]
fn probe_login_shell_path() -> Option<OsString> {
    if std::env::var_os("OWC_AI_NO_LOGIN_SHELL").is_some() {
        return None;
    }
    for shell in login_shell_candidates() {
        if let Some(path) = probe_shell(&shell, LOGIN_SHELL_TIMEOUT) {
            return Some(path);
        }
    }
    if cfg!(target_os = "macos")
        && let Some(output) = run_with_timeout(
            "/bin/launchctl",
            &["getenv", "PATH"],
            LAUNCHCTL_TIMEOUT,
            None,
        )
    {
        let trimmed = output.trim();
        if !trimmed.is_empty() {
            return Some(OsString::from(trimmed));
        }
    }
    None
}

#[cfg(unix)]
fn cached_login_path(force_refresh: bool) -> Option<OsString> {
    if std::env::var_os("OWC_AI_NO_LOGIN_SHELL").is_some() {
        return None;
    }
    if !force_refresh
        && let Ok(guard) = cache().lock()
        && let Some(value) = guard.value.as_ref()
    {
        return value.clone();
    }
    let _probe_guard = probe_lock().lock().ok();
    let start_gen = {
        let Ok(guard) = cache().lock() else {
            return None;
        };
        if !force_refresh && let Some(value) = guard.value.as_ref() {
            return value.clone();
        }
        guard.generation
    };
    let probed = probe_login_shell_path();
    if let Ok(mut guard) = cache().lock()
        && guard.generation == start_gen
    {
        guard.generation += 1;
        guard.value = Some(probed.clone());
    }
    probed
}

#[cfg(not(unix))]
fn cached_login_path(_force_refresh: bool) -> Option<OsString> {
    None
}

fn t3_code_antigravity_dir(home: &Path) -> Option<PathBuf> {
    let os = if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(target_os = "windows") {
        "win32"
    } else {
        "linux"
    };
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x64"
    };
    let managed = home.join(format!(".t3/tools/antigravity-acp/{os}-{arch}"));
    let active = fs::read(managed.join("active.json")).ok()?;
    let active: serde_json::Value = serde_json::from_slice(&active).ok()?;
    let release = active.get("releaseId")?.as_str()?;
    let plain = !release.is_empty() && release.bytes().all(|byte| byte.is_ascii_alphanumeric());
    plain.then(|| managed.join("versions").join(release))
}

fn standard_cli_dirs(home: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if cfg!(target_os = "macos") {
        dirs.push(PathBuf::from("/opt/homebrew/bin"));
        dirs.push(PathBuf::from("/opt/homebrew/sbin"));
        dirs.push(PathBuf::from("/usr/local/bin"));
    } else if cfg!(unix) {
        dirs.push(PathBuf::from("/home/linuxbrew/.linuxbrew/bin"));
        dirs.push(PathBuf::from("/usr/local/bin"));
    }
    if let Some(home) = home {
        for rel in [
            ".local/bin",
            ".claude/local",
            ".codex/packages/standalone/current/bin",
            ".antigravity/bin",
            ".gemini/antigravity/bin",
        ] {
            dirs.push(home.join(rel));
        }
        #[cfg(windows)]
        {
            for rel in [".claude/bin", ".volta/bin", "scoop/shims"] {
                dirs.push(home.join(rel));
            }
            if let Some(appdata) = std::env::var_os("APPDATA") {
                dirs.push(PathBuf::from(appdata).join("npm"));
            }
            if let Some(local) = std::env::var_os("LOCALAPPDATA") {
                let local = PathBuf::from(local);
                dirs.push(local.join("Microsoft").join("WinGet").join("Links"));
                dirs.push(local.join("Programs").join("Claude"));
            }
        }
        dirs.extend(t3_code_antigravity_dir(home));
    }
    dirs.into_iter().filter(|dir| dir.is_dir()).collect()
}

pub(crate) fn merge_paths(
    inherited: Option<&OsStr>,
    probed: Option<&OsStr>,
    extra_dirs: &[PathBuf],
) -> OsString {
    let mut entries = Vec::new();
    let mut seen = HashSet::new();
    for raw in [inherited, probed].into_iter().flatten() {
        for dir in std::env::split_paths(raw) {
            if dir.as_os_str().is_empty() {
                continue;
            }
            if seen.insert(dir.clone()) {
                entries.push(dir);
            }
        }
    }
    for dir in extra_dirs {
        if dir.as_os_str().is_empty() {
            continue;
        }
        if seen.insert(dir.clone()) {
            entries.push(dir.clone());
        }
    }
    std::env::join_paths(entries).unwrap_or_else(|_| inherited.unwrap_or_default().to_os_string())
}

pub fn warm_shell_path() {
    let _ = cached_login_path(false);
}

pub fn refresh_shell_path() {
    let _ = cached_login_path(true);
}

pub(crate) fn effective_path() -> OsString {
    let inherited = std::env::var_os("PATH");
    if std::env::var_os("OWC_AI_NO_LOGIN_SHELL").is_some() {
        return inherited.unwrap_or_default();
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    let probed = cached_login_path(false);
    let extras = standard_cli_dirs(home.as_deref());
    merge_paths(inherited.as_deref(), probed.as_deref(), &extras)
}

pub(crate) fn find_executable_in_path(name: &str, path_env: &OsStr) -> Option<PathBuf> {
    for dir in std::env::split_paths(path_env) {
        if !dir.is_absolute() {
            continue;
        }
        if let Some(found) = resolve_executable_path(&dir.join(name)) {
            return Some(found);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn extract_marked_path_ignores_shell_banner_noise() {
        let noisy = format!(
            "Welcome to zsh\n{PATH_MARKER_START}\n/opt/homebrew/bin:/Users/test/.local/bin\n{PATH_MARKER_END}\nbye\n"
        );
        assert_eq!(
            extract_marked_path(&noisy),
            Some(OsString::from("/opt/homebrew/bin:/Users/test/.local/bin"))
        );
        assert_eq!(extract_marked_path("no markers here"), None);
    }

    #[cfg(unix)]
    #[test]
    fn shell_capture_command_handles_posix_fish_and_nu() {
        assert!(shell_capture_command("/bin/zsh").contains("\"$PATH\""));
        assert!(shell_capture_command("/opt/homebrew/bin/fish").contains("string join ':' $PATH"));
        assert!(shell_capture_command("/usr/local/bin/nu").contains("$env.PATH | str join ':'"));
    }

    #[test]
    fn merge_paths_preserves_order_and_deduplicates() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let third = tempfile::tempdir().unwrap();
        let fourth = tempfile::tempdir().unwrap();
        let fifth = tempfile::tempdir().unwrap();
        let inherited = std::env::join_paths([first.path(), second.path()]).unwrap();
        let probed = std::env::join_paths([third.path(), first.path(), fourth.path()]).unwrap();
        let merged = merge_paths(
            Some(inherited.as_os_str()),
            Some(probed.as_os_str()),
            &[third.path().to_path_buf(), fifth.path().to_path_buf()],
        );
        let dirs: Vec<PathBuf> = std::env::split_paths(&merged).collect();
        assert_eq!(
            dirs,
            vec![
                first.path().to_path_buf(),
                second.path().to_path_buf(),
                third.path().to_path_buf(),
                fourth.path().to_path_buf(),
                fifth.path().to_path_buf(),
            ]
        );
    }

    #[test]
    fn t3_code_antigravity_is_searched_last_and_follows_its_active_release() {
        let home = tempfile::tempdir().unwrap();
        let os = if cfg!(target_os = "macos") {
            "darwin"
        } else if cfg!(target_os = "windows") {
            "win32"
        } else {
            "linux"
        };
        let arch = if cfg!(target_arch = "aarch64") {
            "arm64"
        } else {
            "x64"
        };
        let managed = home
            .path()
            .join(format!(".t3/tools/antigravity-acp/{os}-{arch}"));
        let own = home.path().join(".local/bin");
        fs::create_dir_all(&own).unwrap();
        for release in ["abc1", "def2"] {
            fs::create_dir_all(managed.join("versions").join(release)).unwrap();
        }
        let searched = |active: &str| {
            fs::write(managed.join("active.json"), active).unwrap();
            standard_cli_dirs(Some(home.path()))
                .into_iter()
                .filter(|dir| dir.starts_with(home.path()))
                .collect::<Vec<_>>()
        };
        for release in ["abc1", "def2"] {
            assert_eq!(
                searched(&format!(r#"{{"releaseId":"{release}"}}"#)),
                [own.clone(), managed.join("versions").join(release)]
            );
        }
        for unusable in [r#"{"releaseId":"../versions"}"#, r#"{"releaseId":""}"#, "{"] {
            assert_eq!(searched(unusable), std::slice::from_ref(&own));
        }
    }

    #[test]
    fn find_executable_in_path_skips_relative_entries() {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        let bin = {
            use std::os::unix::fs::PermissionsExt;
            let bin = dir.path().join("demo-cli");
            fs::write(&bin, b"#!/bin/sh\nexit 0\n").unwrap();
            fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
            bin
        };
        #[cfg(windows)]
        let bin = {
            let bin = dir.path().join("demo-cli.cmd");
            fs::write(&bin, b"@echo off\r\nexit /b 0\r\n").unwrap();
            bin
        };

        assert_eq!(find_executable_in_path("demo-cli", OsStr::new(".")), None);
        assert_eq!(
            find_executable_in_path("demo-cli", dir.path().as_os_str()),
            Some(bin)
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_executable_resolution_prefers_exe_over_cmd_and_rejects_non_executables() {
        let dir = tempfile::tempdir().unwrap();
        let txt = dir.path().join("notes.txt");
        let bare = dir.path().join("bare");
        fs::write(&txt, b"text").unwrap();
        fs::write(&bare, b"plain").unwrap();
        assert!(!is_executable_file(&txt));
        assert!(!is_executable_file(&bare));
        assert_eq!(
            find_executable_in_path("bare", dir.path().as_os_str()),
            None
        );

        let cmd = dir.path().join("tool.cmd");
        fs::write(&cmd, b"@echo off\r\n").unwrap();
        assert_eq!(
            find_executable_in_path("tool", dir.path().as_os_str()),
            Some(cmd.clone())
        );
        assert_eq!(resolve_executable_path(&dir.path().join("tool")), Some(cmd));

        let exe = dir.path().join("tool.exe");
        fs::write(&exe, b"MZ").unwrap();
        assert_eq!(
            find_executable_in_path("tool", dir.path().as_os_str()),
            Some(exe.clone())
        );
        assert_eq!(resolve_executable_path(&dir.path().join("tool")), Some(exe));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn cli_command_runs_cmd_shim_silently_over_pipes() {
        let dir = tempfile::tempdir().unwrap();
        let shim = dir.path().join("hello.cmd");
        fs::write(&shim, b"@echo off\r\necho ok-%1\r\n").unwrap();
        let output = cli_command(&shim)
            .arg("win")
            .stdin(std::process::Stdio::null())
            .output()
            .await
            .unwrap();
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "ok-win");
    }

    #[cfg(unix)]
    #[test]
    fn probe_shell_returns_fast_when_background_child_keeps_stdout_open_and_times_out_slow_shell() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let bg_shell = dir.path().join("bg_shell");
        fs::write(
            &bg_shell,
            format!(
                "#!/bin/sh\nsleep 30 &\nprintf 'banner\\n{PATH_MARKER_START}\\n/custom/bin\\n{PATH_MARKER_END}\\n'\nexit 0\n"
            ),
        )
        .unwrap();
        fs::set_permissions(&bg_shell, fs::Permissions::from_mode(0o755)).unwrap();

        let start = Instant::now();
        let got = probe_shell(bg_shell.to_str().unwrap(), Duration::from_secs(2));
        assert_eq!(got, Some(OsString::from("/custom/bin")));
        assert!(start.elapsed() < Duration::from_secs(2));

        let slow_shell = dir.path().join("slow_shell");
        fs::write(&slow_shell, "#!/bin/sh\nsleep 10\n").unwrap();
        fs::set_permissions(&slow_shell, fs::Permissions::from_mode(0o755)).unwrap();

        let slow_start = Instant::now();
        let timed_out = probe_shell(slow_shell.to_str().unwrap(), Duration::from_millis(250));
        assert_eq!(timed_out, None);
        assert!(slow_start.elapsed() < Duration::from_secs(2));
    }
}
