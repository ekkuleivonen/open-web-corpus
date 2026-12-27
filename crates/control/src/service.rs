use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use nix::unistd::{Uid, User};

use crate::data::is_default_data_dir;

pub const SYSTEMD_SERVICE_NAME: &str = "owc.service";
pub const LAUNCHD_LABEL: &str = "org.openwebcorpus.owc";
pub const LAUNCHD_PLIST_NAME: &str = "org.openwebcorpus.owc.plist";

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Linux,
    Macos,
    Unsupported,
}

impl Platform {
    pub fn current() -> Self {
        match std::env::consts::OS {
            "linux" => Self::Linux,
            "macos" => Self::Macos,
            _ => Self::Unsupported,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartOutcome {
    NotDefaultDataDir,
    Managed { notice: Option<String> },
    Fallback { notice: String },
}

#[derive(Clone, Debug)]
pub struct ServiceEnv {
    pub platform: Platform,
    pub home: Option<PathBuf>,
    pub xdg_config_home: Option<PathBuf>,
    pub unit_dir_override: Option<PathBuf>,
    pub bin_dir_override: Option<PathBuf>,
    pub username: Option<String>,
    pub uid: u32,
    pub allow_real_manager: bool,
}

fn same_dir(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    match (fs::canonicalize(left), fs::canonicalize(right)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

impl ServiceEnv {
    pub fn from_env() -> Self {
        let home = std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let xdg_config_home = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let current_uid = Uid::current();
        let account = User::from_uid(current_uid).ok().flatten();
        let mut uid = current_uid.as_raw();
        let mut username = account
            .as_ref()
            .map(|u| u.name.clone())
            .or_else(|| std::env::var("USER").ok().filter(|v| !v.is_empty()));
        let mut allow_real_manager = match (&home, &account) {
            (Some(home), Some(user)) => same_dir(home, &user.dir),
            (Some(_), None) => true,
            (None, _) => false,
        };
        let mut platform = Platform::current();
        let mut unit_dir_override = None;
        let mut bin_dir_override = None;

        if cfg!(debug_assertions) {
            if let Some(dir) = std::env::var_os("OWC_TEST_SERVICE_DIR").filter(|v| !v.is_empty()) {
                unit_dir_override = Some(PathBuf::from(dir));
                allow_real_manager = true;
            }
            if let Some(dir) = std::env::var_os("OWC_TEST_SERVICE_BIN").filter(|v| !v.is_empty()) {
                bin_dir_override = Some(PathBuf::from(dir));
            }
            if let Ok(os) = std::env::var("OWC_TEST_SERVICE_OS") {
                platform = match os.trim() {
                    "linux" => Platform::Linux,
                    "macos" => Platform::Macos,
                    "none" => Platform::Unsupported,
                    _ => platform,
                };
            }
            if let Ok(user) = std::env::var("OWC_TEST_SERVICE_USER")
                && !user.trim().is_empty()
            {
                username = Some(user);
            }
            if let Ok(raw) = std::env::var("OWC_TEST_SERVICE_UID")
                && let Ok(parsed) = raw.trim().parse::<u32>()
            {
                uid = parsed;
            }
        }

        Self {
            platform,
            home,
            xdg_config_home,
            unit_dir_override,
            bin_dir_override,
            username,
            uid,
            allow_real_manager,
        }
    }

    pub fn applies_to(&self, data: &Path) -> bool {
        self.allow_real_manager
            && self
                .home
                .as_deref()
                .is_some_and(|home| is_default_data_dir(data, Some(home)))
    }

    pub fn service_dir(&self) -> Option<PathBuf> {
        if let Some(dir) = &self.unit_dir_override {
            return Some(dir.clone());
        }
        match self.platform {
            Platform::Linux => self
                .xdg_config_home
                .as_ref()
                .map(|dir| dir.join("systemd/user"))
                .or_else(|| {
                    self.home
                        .as_ref()
                        .map(|home| home.join(".config/systemd/user"))
                }),
            Platform::Macos => self
                .home
                .as_ref()
                .map(|home| home.join("Library/LaunchAgents")),
            Platform::Unsupported => None,
        }
    }

    pub fn service_file_path(&self) -> Option<PathBuf> {
        let dir = self.service_dir()?;
        match self.platform {
            Platform::Linux => Some(dir.join(SYSTEMD_SERVICE_NAME)),
            Platform::Macos => Some(dir.join(LAUNCHD_PLIST_NAME)),
            Platform::Unsupported => None,
        }
    }

    fn tool(&self, name: &str) -> PathBuf {
        match &self.bin_dir_override {
            Some(dir) => dir.join(name),
            None => PathBuf::from(name),
        }
    }

    fn run_tool(&self, name: &str, args: &[&str]) -> io::Result<Output> {
        Command::new(self.tool(name))
            .args(args)
            .stdin(Stdio::null())
            .output()
    }

    fn systemd_available(&self) -> bool {
        self.run_tool("systemctl", &["--user", "show-environment"])
            .is_ok_and(|output| output.status.success())
    }

    fn launchd_domain(&self) -> String {
        format!("gui/{}", self.uid)
    }

    fn launchd_target(&self) -> String {
        format!("gui/{}/{LAUNCHD_LABEL}", self.uid)
    }

    fn launchd_available(&self) -> bool {
        let domain = self.launchd_domain();
        self.run_tool("launchctl", &["print", &domain])
            .is_ok_and(|output| output.status.success())
    }

    fn ensure_linger(&self) -> Option<String> {
        let user = self.username.as_deref().unwrap_or("");
        let mut show_args = vec!["--no-pager", "--no-ask-password", "show-user"];
        if !user.is_empty() {
            show_args.push(user);
        }
        show_args.extend(["-p", "Linger", "--value"]);
        if let Ok(output) = self.run_tool("loginctl", &show_args)
            && output.status.success()
            && String::from_utf8_lossy(&output.stdout).trim() == "yes"
        {
            return None;
        }
        let mut enable_args = vec!["--no-ask-password", "enable-linger"];
        if !user.is_empty() {
            enable_args.push(user);
        }
        if let Ok(output) = self.run_tool("loginctl", &enable_args)
            && output.status.success()
        {
            return None;
        }
        let command = if user.is_empty() {
            "sudo loginctl enable-linger $USER".to_owned()
        } else {
            format!("sudo loginctl enable-linger {user}")
        };
        Some(format!(
            "This peer will start when you log in. To start it after a reboot before anyone logs in, run:\n  {command}"
        ))
    }

    pub fn start(&self, data: &Path, exe: &Path, log_path: &Path) -> Result<StartOutcome, String> {
        if !self.applies_to(data) {
            return Ok(StartOutcome::NotDefaultDataDir);
        }
        match self.platform {
            Platform::Linux => self.start_systemd(exe),
            Platform::Macos => self.start_launchd(exe, log_path),
            Platform::Unsupported => Ok(StartOutcome::Fallback {
                notice: "Automatic startup after a reboot is not supported on this system, so this peer will not start by itself after a reboot.".to_owned(),
            }),
        }
    }

    fn start_systemd(&self, exe: &Path) -> Result<StartOutcome, String> {
        if !self.systemd_available() {
            return Ok(StartOutcome::Fallback {
                notice: "Systemd user services are not available here, so this peer will not start by itself after a reboot.".to_owned(),
            });
        }
        let path = self
            .service_file_path()
            .ok_or_else(|| "cannot determine systemd user unit folder".to_owned())?;
        let contents = render_systemd_unit(exe);
        atomic_write(&path, contents.as_bytes())?;
        run_checked(
            self.run_tool("systemctl", &["--user", "daemon-reload"]),
            "reloading systemd user units",
        )?;
        run_checked(
            self.run_tool("systemctl", &["--user", "enable", SYSTEMD_SERVICE_NAME]),
            "enabling the systemd user service",
        )?;
        let _ = self.run_tool(
            "systemctl",
            &["--user", "reset-failed", SYSTEMD_SERVICE_NAME],
        );
        run_checked(
            self.run_tool("systemctl", &["--user", "restart", SYSTEMD_SERVICE_NAME]),
            "starting the systemd user service",
        )?;
        let notice = self.ensure_linger();
        Ok(StartOutcome::Managed { notice })
    }

    fn start_launchd(&self, exe: &Path, log_path: &Path) -> Result<StartOutcome, String> {
        if !self.launchd_available() {
            return Ok(StartOutcome::Fallback {
                notice: "LaunchAgent services are not available here, so this peer will not start by itself after a reboot.".to_owned(),
            });
        }
        let path = self
            .service_file_path()
            .ok_or_else(|| "cannot determine LaunchAgents folder".to_owned())?;
        let contents = render_launchd_plist(exe, log_path);
        atomic_write(&path, contents.as_bytes())?;
        let domain = self.launchd_domain();
        let target = self.launchd_target();
        let _ = self.run_tool("launchctl", &["bootout", &target]);
        let _ = self.run_tool("launchctl", &["enable", &target]);
        let plist_arg = path.to_string_lossy();
        run_checked(
            self.run_tool("launchctl", &["bootstrap", &domain, &plist_arg]),
            "starting the LaunchAgent",
        )?;
        Ok(StartOutcome::Managed { notice: None })
    }

    pub fn is_active(&self, data: &Path) -> bool {
        if !self.applies_to(data) {
            return false;
        }
        match self.platform {
            Platform::Linux => {
                if !self.systemd_available() {
                    return false;
                }
                self.run_tool("systemctl", &["--user", "is-active", SYSTEMD_SERVICE_NAME])
                    .ok()
                    .is_some_and(|output| {
                        matches!(
                            String::from_utf8_lossy(&output.stdout).trim(),
                            "active" | "activating" | "reloading"
                        )
                    })
            }
            Platform::Macos => {
                if !self.launchd_available() {
                    return false;
                }
                let target = self.launchd_target();
                self.run_tool("launchctl", &["print", &target])
                    .is_ok_and(|output| output.status.success())
            }
            Platform::Unsupported => false,
        }
    }

    pub fn disable_and_stop(&self, data: &Path) -> Result<(), String> {
        if !self.applies_to(data) {
            return Ok(());
        }
        match self.platform {
            Platform::Linux => {
                let unit_exists = self
                    .service_file_path()
                    .is_some_and(|path| path.exists() || path.is_symlink());
                let wants_link = self
                    .service_dir()
                    .map(|dir| dir.join("default.target.wants").join(SYSTEMD_SERVICE_NAME));
                if !self.systemd_available() {
                    if let Some(link) = wants_link {
                        let _ = fs::remove_file(link);
                    }
                    return Ok(());
                }
                if !unit_exists && !self.is_active(data) {
                    return Ok(());
                }
                let _ = self.run_tool("systemctl", &["--user", "disable", SYSTEMD_SERVICE_NAME]);
                let _ = self.run_tool("systemctl", &["--user", "stop", SYSTEMD_SERVICE_NAME]);
                let _ = self.run_tool(
                    "systemctl",
                    &["--user", "reset-failed", SYSTEMD_SERVICE_NAME],
                );
                Ok(())
            }
            Platform::Macos => {
                let Some(path) = self.service_file_path() else {
                    return Ok(());
                };
                if !path.exists() && !path.is_symlink() && !self.is_active(data) {
                    return Ok(());
                }
                let target = self.launchd_target();
                if self.launchd_available() {
                    let disabled = self
                        .run_tool("launchctl", &["disable", &target])
                        .is_ok_and(|output| output.status.success());
                    let _ = self.run_tool("launchctl", &["bootout", &target]);
                    if !disabled {
                        let _ = fs::remove_file(&path);
                    }
                } else {
                    let _ = fs::remove_file(&path);
                }
                Ok(())
            }
            Platform::Unsupported => Ok(()),
        }
    }

    pub fn stop_for_update(&self, data: &Path) {
        if !self.applies_to(data) {
            return;
        }
        match self.platform {
            Platform::Linux => {
                let unit_exists = self
                    .service_file_path()
                    .is_some_and(|path| path.exists() || path.is_symlink());
                if unit_exists && self.systemd_available() {
                    let _ = self.run_tool("systemctl", &["--user", "stop", SYSTEMD_SERVICE_NAME]);
                }
            }
            Platform::Macos => {
                let plist_exists = self
                    .service_file_path()
                    .is_some_and(|path| path.exists() || path.is_symlink());
                if plist_exists && self.launchd_available() {
                    let target = self.launchd_target();
                    let _ = self.run_tool("launchctl", &["bootout", &target]);
                }
            }
            Platform::Unsupported => {}
        }
    }

    pub fn remove(&self, data: &Path) -> Result<(), String> {
        if !self.applies_to(data) {
            return Ok(());
        }
        match self.platform {
            Platform::Linux => {
                let path = self.service_file_path();
                let wants_link = self
                    .service_dir()
                    .map(|dir| dir.join("default.target.wants").join(SYSTEMD_SERVICE_NAME));
                let has_files = path.as_ref().is_some_and(|p| p.exists() || p.is_symlink())
                    || wants_link
                        .as_ref()
                        .is_some_and(|p| p.exists() || p.is_symlink());
                let systemd = self.systemd_available();
                if systemd && (has_files || self.is_active(data)) {
                    let _ = self.run_tool(
                        "systemctl",
                        &["--user", "disable", "--now", SYSTEMD_SERVICE_NAME],
                    );
                }
                if let Some(path) = &path {
                    remove_if_exists(path)?;
                }
                if let Some(link) = &wants_link {
                    remove_if_exists(link)?;
                }
                if systemd && has_files {
                    let _ = self.run_tool("systemctl", &["--user", "daemon-reload"]);
                    let _ = self.run_tool(
                        "systemctl",
                        &["--user", "reset-failed", SYSTEMD_SERVICE_NAME],
                    );
                }
                Ok(())
            }
            Platform::Macos => {
                let path = self.service_file_path();
                let has_file = path.as_ref().is_some_and(|p| p.exists() || p.is_symlink());
                if self.launchd_available() && (has_file || self.is_active(data)) {
                    let target = self.launchd_target();
                    let _ = self.run_tool("launchctl", &["disable", &target]);
                    let _ = self.run_tool("launchctl", &["bootout", &target]);
                }
                if let Some(path) = &path {
                    remove_if_exists(path)?;
                }
                Ok(())
            }
            Platform::Unsupported => Ok(()),
        }
    }

    pub fn refresh_executable_if_installed(&self, data: &Path, exe: &Path, log_path: &Path) {
        if !self.applies_to(data) {
            return;
        }
        let Some(path) = self.service_file_path() else {
            return;
        };
        if !path.is_file() {
            return;
        }
        let expected = match self.platform {
            Platform::Linux => render_systemd_unit(exe),
            Platform::Macos => render_launchd_plist(exe, log_path),
            Platform::Unsupported => return,
        };
        if fs::read_to_string(&path).ok().as_deref() == Some(expected.as_str()) {
            return;
        }
        if atomic_write(&path, expected.as_bytes()).is_ok()
            && self.platform == Platform::Linux
            && self.systemd_available()
        {
            let _ = self.run_tool("systemctl", &["--user", "daemon-reload"]);
        }
    }
}

pub fn start_if_default(data: &Path, exe: &Path, log_path: &Path) -> Result<StartOutcome, String> {
    ServiceEnv::from_env().start(data, exe, log_path)
}

pub fn is_active(data: &Path) -> bool {
    ServiceEnv::from_env().is_active(data)
}

pub fn disable_and_stop(data: &Path) -> Result<(), String> {
    ServiceEnv::from_env().disable_and_stop(data)
}

pub fn stop_for_update(data: &Path) {
    ServiceEnv::from_env().stop_for_update(data)
}

pub fn remove(data: &Path) -> Result<(), String> {
    ServiceEnv::from_env().remove(data)
}

pub fn refresh_executable_if_installed(data: &Path, exe: &Path, log_path: &Path) {
    ServiceEnv::from_env().refresh_executable_if_installed(data, exe, log_path)
}

fn remove_if_exists(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("could not remove {}: {error}", path.display())),
    }
}

fn run_checked(result: io::Result<Output>, action: &str) -> Result<(), String> {
    let output = result.map_err(|error| format!("{action}: {error}"))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    if stderr.is_empty() {
        Err(format!("{action} failed ({})", output.status))
    } else {
        Err(format!("{action}: {stderr}"))
    }
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("cannot determine parent directory for {}", path.display()))?;
    fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
    let name = path
        .file_name()
        .ok_or_else(|| format!("cannot determine file name for {}", path.display()))?
        .to_string_lossy();
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp = parent.join(format!(".{name}.tmp.{}.{seq}", std::process::id()));
    let write = (|| -> io::Result<()> {
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o644)
            .open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(error) = write {
        let _ = fs::remove_file(&temp);
        return Err(format!("{}: {error}", path.display()));
    }
    if let Err(error) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(format!("{}: {error}", path.display()));
    }
    Ok(())
}

pub fn quote_systemd_arg(arg: &str) -> String {
    let needs_quotes = arg.is_empty()
        || arg
            .chars()
            .any(|ch| ch.is_whitespace() || matches!(ch, '"' | '\'' | '\\' | ';' | '$' | '%'));
    if !needs_quotes {
        return arg.to_owned();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    for ch in arg.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '%' => out.push_str("%%"),
            '$' => out.push_str("$$"),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

pub fn render_systemd_unit(exe: &Path) -> String {
    let exe_arg = quote_systemd_arg(&exe.to_string_lossy());
    format!(
        "[Unit]\n\
         Description=Open Web Corpus peer\n\
         After=network-online.target\n\
         StartLimitIntervalSec=60\n\
         StartLimitBurst=5\n\
         \n\
         [Service]\n\
         Type=simple\n\
         ExecStart={exe_arg} peer run\n\
         Restart=on-failure\n\
         RestartSec=5\n\
         TimeoutStopSec=30\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n"
    )
}

pub fn xml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

pub fn render_launchd_plist(exe: &Path, log_path: &Path) -> String {
    let exe_xml = xml_escape(&exe.to_string_lossy());
    let log_xml = xml_escape(&log_path.to_string_lossy());
    [
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>",
        "<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">",
        "<plist version=\"1.0\">",
        "<dict>",
        "  <key>Label</key>",
        &format!("  <string>{LAUNCHD_LABEL}</string>"),
        "  <key>ProgramArguments</key>",
        "  <array>",
        &format!("    <string>{exe_xml}</string>"),
        "    <string>peer</string>",
        "    <string>run</string>",
        "  </array>",
        "  <key>RunAtLoad</key>",
        "  <true/>",
        "  <key>KeepAlive</key>",
        "  <dict>",
        "    <key>SuccessfulExit</key>",
        "    <false/>",
        "  </dict>",
        "  <key>ThrottleInterval</key>",
        "  <integer>5</integer>",
        "  <key>StandardOutPath</key>",
        &format!("  <string>{log_xml}</string>"),
        "  <key>StandardErrorPath</key>",
        &format!("  <string>{log_xml}</string>"),
        "</dict>",
        "</plist>",
        "",
    ]
    .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn write_tool(dir: &Path, name: &str, body: &str) {
        let path = dir.join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn test_env(root: &Path, platform: Platform) -> (ServiceEnv, PathBuf, PathBuf, PathBuf) {
        let home = root.join("home");
        let data = home.join(".local/share/owc");
        let unit_dir = root.join("units");
        let bin_dir = root.join("bin");
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(&bin_dir).unwrap();
        let env = ServiceEnv {
            platform,
            home: Some(home),
            xdg_config_home: None,
            unit_dir_override: Some(unit_dir.clone()),
            bin_dir_override: Some(bin_dir.clone()),
            username: Some("alice".to_owned()),
            uid: 501,
            allow_real_manager: true,
        };
        (env, data, unit_dir, bin_dir)
    }

    #[test]
    fn systemd_unit_renders_restart_on_failure_and_escapes_special_paths() {
        let simple = render_systemd_unit(Path::new("/home/alice/.local/bin/owc"));
        assert!(simple.contains("ExecStart=/home/alice/.local/bin/owc peer run\n"));
        assert!(simple.contains("Restart=on-failure\n"));
        assert!(simple.contains("RestartSec=5\n"));
        assert!(simple.contains("StartLimitIntervalSec=60\n"));
        assert!(simple.contains("StartLimitBurst=5\n"));
        assert!(simple.contains("WantedBy=default.target\n"));

        let spaced = render_systemd_unit(Path::new(r#"/home/alice/my apps/100% $owc "bin"/owc"#));
        assert!(
            spaced.contains(r#"ExecStart="/home/alice/my apps/100%% $$owc \"bin\"/owc" peer run"#),
            "{spaced}"
        );
    }

    #[test]
    fn launchd_plist_renders_unsuccessful_exit_keepalive_and_escapes_xml() {
        let plist = render_launchd_plist(
            Path::new("/Applications/Open Web Corpus & Friends.app/Contents/MacOS/owc"),
            Path::new("/Users/alice/.local/share/owc/peer/run/peer.log"),
        );
        assert!(plist.contains("<string>org.openwebcorpus.owc</string>"));
        assert!(plist.contains(
            "<string>/Applications/Open Web Corpus &amp; Friends.app/Contents/MacOS/owc</string>"
        ));
        assert!(plist.contains("<key>RunAtLoad</key>\n  <true/>"));
        assert!(plist.contains(
            "<key>KeepAlive</key>\n  <dict>\n    <key>SuccessfulExit</key>\n    <false/>\n  </dict>"
        ));
        assert!(plist.contains("<key>ThrottleInterval</key>\n  <integer>5</integer>"));
        assert!(plist.contains("<string>/Users/alice/.local/share/owc/peer/run/peer.log</string>"));
    }

    #[test]
    fn custom_data_dir_never_touches_service_manager() {
        let dir = tempfile::tempdir().unwrap();
        let (env, _, unit_dir, bin_dir) = test_env(dir.path(), Platform::Linux);
        let log = dir.path().join("calls.log");
        write_tool(
            &bin_dir,
            "systemctl",
            &format!("echo \"systemctl $*\" >> \"{}\"", log.display()),
        );
        let custom = dir.path().join("custom-data");
        fs::create_dir_all(&custom).unwrap();

        let outcome = env
            .start(
                &custom,
                Path::new("/usr/local/bin/owc"),
                &custom.join("peer/run/peer.log"),
            )
            .unwrap();
        assert_eq!(outcome, StartOutcome::NotDefaultDataDir);
        env.disable_and_stop(&custom).unwrap();
        env.stop_for_update(&custom);
        env.remove(&custom).unwrap();
        assert!(!log.exists());
        assert!(!unit_dir.exists());
    }

    #[test]
    fn linux_start_stop_delete_and_linger_advice() {
        let dir = tempfile::tempdir().unwrap();
        let (env, data, unit_dir, bin_dir) = test_env(dir.path(), Platform::Linux);
        let log = dir.path().join("calls.log");
        write_tool(
            &bin_dir,
            "systemctl",
            &format!("echo \"systemctl $*\" >> \"{}\"\nexit 0", log.display()),
        );
        write_tool(
            &bin_dir,
            "loginctl",
            &format!(
                "echo \"loginctl $*\" >> \"{}\"\nif [ \"$3\" = show-user ]; then echo no; exit 0; fi\nexit 1",
                log.display()
            ),
        );

        let exe = Path::new("/home/alice/.local/bin/owc");
        let outcome = env
            .start(&data, exe, &data.join("peer/run/peer.log"))
            .unwrap();
        match outcome {
            StartOutcome::Managed { notice } => {
                let notice = notice.expect("expected linger advice");
                assert!(
                    notice.contains("sudo loginctl enable-linger alice"),
                    "{notice}"
                );
            }
            other => panic!("expected Managed, got {other:?}"),
        }
        let unit = unit_dir.join(SYSTEMD_SERVICE_NAME);
        assert!(unit.is_file());
        assert!(
            fs::read_to_string(&unit)
                .unwrap()
                .contains("ExecStart=/home/alice/.local/bin/owc peer run")
        );

        let calls = fs::read_to_string(&log).unwrap();
        assert!(calls.contains("systemctl --user daemon-reload"), "{calls}");
        assert!(
            calls.contains("systemctl --user enable owc.service"),
            "{calls}"
        );
        assert!(
            calls.contains("systemctl --user restart owc.service"),
            "{calls}"
        );
        assert!(
            calls.contains("loginctl --no-ask-password enable-linger alice"),
            "{calls}"
        );

        write_tool(
            &bin_dir,
            "loginctl",
            &format!(
                "echo \"loginctl $*\" >> \"{}\"\nif [ \"$3\" = show-user ]; then echo yes; fi\nexit 0",
                log.display()
            ),
        );
        assert_eq!(
            env.start(&data, exe, &data.join("peer/run/peer.log"))
                .unwrap(),
            StartOutcome::Managed { notice: None }
        );

        env.disable_and_stop(&data).unwrap();
        assert!(unit.is_file());
        let calls = fs::read_to_string(&log).unwrap();
        assert!(
            calls.contains("systemctl --user disable owc.service"),
            "{calls}"
        );
        assert!(
            calls.contains("systemctl --user stop owc.service"),
            "{calls}"
        );

        let new_exe = Path::new("/home/alice/.local/lib/open-web-corpus/owc");
        env.refresh_executable_if_installed(&data, new_exe, &data.join("peer/run/peer.log"));
        assert!(
            fs::read_to_string(&unit)
                .unwrap()
                .contains("ExecStart=/home/alice/.local/lib/open-web-corpus/owc peer run")
        );

        env.remove(&data).unwrap();
        assert!(!unit.exists());
        let calls = fs::read_to_string(&log).unwrap();
        assert!(
            calls.contains("systemctl --user disable --now owc.service"),
            "{calls}"
        );
    }

    #[test]
    fn linux_without_systemd_falls_back_with_plain_notice() {
        let dir = tempfile::tempdir().unwrap();
        let (env, data, unit_dir, bin_dir) = test_env(dir.path(), Platform::Linux);
        write_tool(
            &bin_dir,
            "systemctl",
            "echo 'System has not been booted with systemd' >&2\nexit 1",
        );

        let outcome = env
            .start(
                &data,
                Path::new("/home/alice/.local/bin/owc"),
                &data.join("peer/run/peer.log"),
            )
            .unwrap();
        match outcome {
            StartOutcome::Fallback { notice } => {
                assert!(
                    notice.contains("will not start by itself after a reboot"),
                    "{notice}"
                );
            }
            other => panic!("expected Fallback, got {other:?}"),
        }
        assert!(!unit_dir.join(SYSTEMD_SERVICE_NAME).exists());
    }

    #[test]
    fn macos_launchagent_start_stop_and_remove() {
        let dir = tempfile::tempdir().unwrap();
        let (env, data, unit_dir, bin_dir) = test_env(dir.path(), Platform::Macos);
        let log = dir.path().join("calls.log");
        write_tool(
            &bin_dir,
            "launchctl",
            &format!("echo \"launchctl $*\" >> \"{}\"\nexit 0", log.display()),
        );

        let exe = Path::new("/Applications/Open Web Corpus.app/Contents/MacOS/owc");
        let log_path = data.join("peer/run/peer.log");
        assert_eq!(
            env.start(&data, exe, &log_path).unwrap(),
            StartOutcome::Managed { notice: None }
        );
        let plist = unit_dir.join(LAUNCHD_PLIST_NAME);
        assert!(plist.is_file());
        let calls = fs::read_to_string(&log).unwrap();
        assert!(
            calls.contains("launchctl enable gui/501/org.openwebcorpus.owc"),
            "{calls}"
        );
        assert!(
            calls.contains(&format!("launchctl bootstrap gui/501 {}", plist.display())),
            "{calls}"
        );

        env.disable_and_stop(&data).unwrap();
        let calls = fs::read_to_string(&log).unwrap();
        assert!(
            calls.contains("launchctl disable gui/501/org.openwebcorpus.owc"),
            "{calls}"
        );
        assert!(
            calls.contains("launchctl bootout gui/501/org.openwebcorpus.owc"),
            "{calls}"
        );
        assert!(plist.is_file());

        env.remove(&data).unwrap();
        assert!(!plist.exists());
    }

    #[test]
    fn macos_without_launchd_falls_back_with_plain_notice() {
        let dir = tempfile::tempdir().unwrap();
        let (env, data, unit_dir, bin_dir) = test_env(dir.path(), Platform::Macos);
        write_tool(&bin_dir, "launchctl", "exit 1");

        let outcome = env
            .start(
                &data,
                Path::new("/Applications/Open Web Corpus.app/Contents/MacOS/owc"),
                &data.join("peer/run/peer.log"),
            )
            .unwrap();
        match outcome {
            StartOutcome::Fallback { notice } => {
                assert!(
                    notice.contains("will not start by itself after a reboot"),
                    "{notice}"
                );
            }
            other => panic!("expected Fallback, got {other:?}"),
        }
        assert!(!unit_dir.join(LAUNCHD_PLIST_NAME).exists());
    }

    #[test]
    fn default_data_dir_matches_canonical_symlink_and_rejects_other_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let real_home = dir.path().join("real-home");
        let link_home = dir.path().join("link-home");
        let default_data = real_home.join(".local/share/owc");
        fs::create_dir_all(&default_data).unwrap();
        std::os::unix::fs::symlink(&real_home, &link_home).unwrap();

        assert!(is_default_data_dir(&default_data, Some(&real_home)));
        assert!(is_default_data_dir(&default_data, Some(&link_home)));
        assert!(!is_default_data_dir(
            &real_home.join(".local/share/owc-trial"),
            Some(&real_home)
        ));
        assert!(!is_default_data_dir(&default_data, None));
    }
}
