use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(unix)]
use nix::unistd::{Uid, User};

use crate::data::is_default_data_dir;

pub const SYSTEMD_SERVICE_NAME: &str = "owc.service";
pub const LAUNCHD_LABEL: &str = "org.openwebcorpus.owc";
pub const LAUNCHD_PLIST_NAME: &str = "org.openwebcorpus.owc.plist";
pub const WINDOWS_RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
pub const WINDOWS_RUN_VALUE: &str = "OpenWebCorpus";
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub const FORWARDED_ENV_VARS: &[&str] = &[
    "OWC_BROWSER_HOME",
    "OWC_DIRECT_ONLY",
    "OWC_NO_BROWSER",
    "OWC_NO_UPDATE_CHECK",
    "OWC_RELEASES_URL",
    "OWC_TEST_CHECK_PAGES",
    "OWC_TEST_NO_SANDBOX",
    "OWC_TEST_SETTINGS",
    "RUST_LOG",
];

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Linux,
    Macos,
    Windows,
    Unsupported,
}

impl Platform {
    pub fn current() -> Self {
        match std::env::consts::OS {
            "linux" => Self::Linux,
            "macos" => Self::Macos,
            "windows" => Self::Windows,
            _ => Self::Unsupported,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartOutcome {
    NotDefaultDataDir,
    Managed { notice: Option<String> },
    Registered,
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
    pub forwarded_env: BTreeMap<String, String>,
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

fn collect_forwarded_env() -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for &name in FORWARDED_ENV_VARS {
        if let Ok(value) = std::env::var(name)
            && !value.is_empty()
            && !value.contains(['\0', '\n', '\r'])
        {
            map.insert(name.to_owned(), value);
        }
    }
    map
}

impl ServiceEnv {
    pub fn from_env() -> Self {
        #[cfg(unix)]
        let (home, xdg_config_home, mut uid, mut username, mut allow_real_manager) = {
            let home = std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from);
            let xdg_config_home = std::env::var_os("XDG_CONFIG_HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from);
            let current_uid = Uid::current();
            let account = User::from_uid(current_uid).ok().flatten();
            let uid = current_uid.as_raw();
            let username = account
                .as_ref()
                .map(|u| u.name.clone())
                .or_else(|| std::env::var("USER").ok().filter(|v| !v.is_empty()));
            let allow_real_manager = match (&home, &account) {
                (Some(home), Some(user)) => same_dir(home, &user.dir),
                (Some(_), None) => true,
                (None, _) => false,
            };
            (home, xdg_config_home, uid, username, allow_real_manager)
        };
        #[cfg(not(unix))]
        let (home, xdg_config_home, mut uid, mut username, mut allow_real_manager) = {
            let profile_local = std::env::var_os("USERPROFILE")
                .filter(|v| !v.is_empty())
                .map(|dir| PathBuf::from(dir).join("AppData").join("Local"));
            let home = std::env::var_os("LOCALAPPDATA")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .or_else(|| profile_local.clone());
            let username = std::env::var("USERNAME")
                .or_else(|_| std::env::var("USER"))
                .ok()
                .filter(|v| !v.is_empty());
            let allow_real_manager = match (&home, &profile_local) {
                (Some(home), Some(expected)) => same_dir(home, expected),
                (Some(_), None) => true,
                (None, _) => false,
            };
            (home, None, 0u32, username, allow_real_manager)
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
                allow_real_manager = true;
            }
            if let Ok(os) = std::env::var("OWC_TEST_SERVICE_OS") {
                platform = match os.trim() {
                    "linux" => Platform::Linux,
                    "macos" => Platform::Macos,
                    "windows" => Platform::Windows,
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
            forwarded_env: collect_forwarded_env(),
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
            Platform::Windows | Platform::Unsupported => None,
        }
    }

    pub fn service_file_path(&self) -> Option<PathBuf> {
        let dir = self.service_dir()?;
        match self.platform {
            Platform::Linux => Some(dir.join(SYSTEMD_SERVICE_NAME)),
            Platform::Macos => Some(dir.join(LAUNCHD_PLIST_NAME)),
            Platform::Windows | Platform::Unsupported => None,
        }
    }

    fn tool(&self, name: &str) -> PathBuf {
        match &self.bin_dir_override {
            Some(dir) => dir.join(name),
            None => PathBuf::from(name),
        }
    }

    fn run_tool(&self, name: &str, args: &[&str]) -> io::Result<Output> {
        let mut command = Command::new(self.tool(name));
        command.args(args).stdin(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        command.output()
    }

    fn systemd_available(&self) -> bool {
        self.run_tool("systemctl", &["--user", "show-environment"])
            .is_ok_and(|output| output.status.success())
    }

    fn systemd_enabled(&self) -> bool {
        self.run_tool("systemctl", &["--user", "is-enabled", SYSTEMD_SERVICE_NAME])
            .ok()
            .is_some_and(|output| {
                output.status.success()
                    && matches!(
                        String::from_utf8_lossy(&output.stdout).trim(),
                        "enabled" | "enabled-runtime"
                    )
            })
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
            Platform::Linux => self.start_systemd(exe, log_path),
            Platform::Macos => self.start_launchd(exe, log_path),
            Platform::Windows => self.start_windows(exe),
            Platform::Unsupported => Ok(StartOutcome::Fallback {
                notice: "Automatic startup after a reboot is not supported on this system, so this peer will not start by itself after a reboot.".to_owned(),
            }),
        }
    }

    fn windows_run_entry(&self) -> Option<String> {
        let output = self
            .run_tool("reg", &["query", WINDOWS_RUN_KEY, "/v", WINDOWS_RUN_VALUE])
            .ok()?;
        if !output.status.success() {
            return None;
        }
        parse_windows_reg_query(&String::from_utf8_lossy(&output.stdout))
    }

    fn start_windows(&self, exe: &Path) -> Result<StartOutcome, String> {
        let command = render_windows_run_command(exe);
        let ok = self
            .run_tool(
                "reg",
                &[
                    "add",
                    WINDOWS_RUN_KEY,
                    "/v",
                    WINDOWS_RUN_VALUE,
                    "/t",
                    "REG_SZ",
                    "/d",
                    &command,
                    "/f",
                ],
            )
            .is_ok_and(|output| output.status.success());
        if ok {
            Ok(StartOutcome::Registered)
        } else {
            Ok(StartOutcome::Fallback {
                notice: "Automatic startup when you sign in could not be enabled here, so this peer will not start by itself after a reboot.".to_owned(),
            })
        }
    }

    fn remove_windows_run_entry(&self) -> Result<(), String> {
        if self.windows_run_entry().is_none() {
            return Ok(());
        }
        run_checked_allowing(
            self.run_tool(
                "reg",
                &["delete", WINDOWS_RUN_KEY, "/v", WINDOWS_RUN_VALUE, "/f"],
            ),
            "disabling Windows sign-in startup",
            is_windows_reg_absent,
        )
    }

    fn start_systemd(&self, exe: &Path, log_path: &Path) -> Result<StartOutcome, String> {
        if !self.systemd_available() {
            return Ok(StartOutcome::Fallback {
                notice: "Systemd user services are not available here, so this peer will not start by itself after a reboot.".to_owned(),
            });
        }
        let path = self
            .service_file_path()
            .ok_or_else(|| "cannot determine systemd user unit folder".to_owned())?;
        let contents = render_systemd_unit(exe, log_path, &self.forwarded_env);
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
        let contents = render_launchd_plist(exe, log_path, &self.forwarded_env);
        atomic_write(&path, contents.as_bytes())?;
        let domain = self.launchd_domain();
        let target = self.launchd_target();
        let _ = self.run_tool("launchctl", &["bootout", &target]);
        run_checked(
            self.run_tool("launchctl", &["enable", &target]),
            "enabling the LaunchAgent",
        )?;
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
            Platform::Windows | Platform::Unsupported => false,
        }
    }

    pub fn is_failed(&self, data: &Path) -> bool {
        if !self.applies_to(data) {
            return false;
        }
        match self.platform {
            Platform::Linux => {
                if !self.systemd_available() {
                    return false;
                }
                self.run_tool("systemctl", &["--user", "is-failed", SYSTEMD_SERVICE_NAME])
                    .is_ok_and(|output| output.status.success())
            }
            Platform::Macos | Platform::Windows | Platform::Unsupported => false,
        }
    }

    pub fn failure_detail(&self, data: &Path) -> String {
        if !self.applies_to(data) {
            return String::new();
        }
        if self.platform == Platform::Linux
            && self.systemd_available()
            && let Ok(output) = self.run_tool(
                "systemctl",
                &[
                    "--user",
                    "status",
                    SYSTEMD_SERVICE_NAME,
                    "--no-pager",
                    "--lines=10",
                ],
            )
        {
            let text = String::from_utf8_lossy(&output.stdout);
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
            let err = String::from_utf8_lossy(&output.stderr);
            let trimmed = err.trim();
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }
        String::new()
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
                        remove_if_exists(&link)?;
                    }
                    return Ok(());
                }
                if !unit_exists && !self.is_active(data) {
                    return Ok(());
                }
                run_checked_allowing(
                    self.run_tool("systemctl", &["--user", "disable", SYSTEMD_SERVICE_NAME]),
                    "disabling the systemd user service",
                    is_systemd_unit_absent,
                )?;
                if self.systemd_enabled() {
                    return Err("the systemd user service is still enabled".to_owned());
                }
                run_checked_allowing(
                    self.run_tool("systemctl", &["--user", "stop", SYSTEMD_SERVICE_NAME]),
                    "stopping the systemd user service",
                    is_systemd_unit_absent,
                )?;
                if self.is_active(data) {
                    return Err("the systemd user service is still active".to_owned());
                }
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
                    run_checked(
                        self.run_tool("launchctl", &["disable", &target]),
                        "disabling the LaunchAgent",
                    )?;
                    run_checked_allowing(
                        self.run_tool("launchctl", &["bootout", &target]),
                        "stopping the LaunchAgent",
                        is_launchd_service_absent,
                    )?;
                    if self.is_active(data) {
                        return Err("the LaunchAgent is still loaded".to_owned());
                    }
                } else {
                    remove_if_exists(&path)?;
                }
                Ok(())
            }
            Platform::Windows => self.remove_windows_run_entry(),
            Platform::Unsupported => Ok(()),
        }
    }

    pub fn stop_for_update(&self, data: &Path) -> Result<(), String> {
        if !self.applies_to(data) {
            return Ok(());
        }
        match self.platform {
            Platform::Linux => {
                let unit_exists = self
                    .service_file_path()
                    .is_some_and(|path| path.exists() || path.is_symlink());
                if unit_exists && self.systemd_available() {
                    run_checked_allowing(
                        self.run_tool("systemctl", &["--user", "stop", SYSTEMD_SERVICE_NAME]),
                        "stopping the systemd user service",
                        is_systemd_unit_absent,
                    )?;
                    if self.is_active(data) {
                        return Err("the systemd user service is still active".to_owned());
                    }
                }
                Ok(())
            }
            Platform::Macos => {
                let plist_exists = self
                    .service_file_path()
                    .is_some_and(|path| path.exists() || path.is_symlink());
                if plist_exists && self.launchd_available() {
                    let target = self.launchd_target();
                    run_checked_allowing(
                        self.run_tool("launchctl", &["bootout", &target]),
                        "stopping the LaunchAgent",
                        is_launchd_service_absent,
                    )?;
                    if self.is_active(data) {
                        return Err("the LaunchAgent is still loaded".to_owned());
                    }
                }
                Ok(())
            }
            Platform::Windows | Platform::Unsupported => Ok(()),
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
                    run_checked_allowing(
                        self.run_tool(
                            "systemctl",
                            &["--user", "disable", "--now", SYSTEMD_SERVICE_NAME],
                        ),
                        "disabling the systemd user service",
                        is_systemd_unit_absent,
                    )?;
                    if self.is_active(data) {
                        return Err("the systemd user service is still active".to_owned());
                    }
                }
                if let Some(path) = &path {
                    remove_if_exists(path)?;
                }
                if let Some(link) = &wants_link {
                    remove_if_exists(link)?;
                }
                if systemd && has_files {
                    run_checked(
                        self.run_tool("systemctl", &["--user", "daemon-reload"]),
                        "reloading systemd user units",
                    )?;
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
                    run_checked(
                        self.run_tool("launchctl", &["disable", &target]),
                        "disabling the LaunchAgent",
                    )?;
                    run_checked_allowing(
                        self.run_tool("launchctl", &["bootout", &target]),
                        "stopping the LaunchAgent",
                        is_launchd_service_absent,
                    )?;
                    if self.is_active(data) {
                        return Err("the LaunchAgent is still loaded".to_owned());
                    }
                }
                if let Some(path) = &path {
                    remove_if_exists(path)?;
                }
                Ok(())
            }
            Platform::Windows => self.remove_windows_run_entry(),
            Platform::Unsupported => Ok(()),
        }
    }

    pub fn refresh_executable_if_installed(&self, data: &Path, exe: &Path, log_path: &Path) {
        if !self.applies_to(data) {
            return;
        }
        if self.platform == Platform::Windows {
            let expected = render_windows_run_command(exe);
            if self
                .windows_run_entry()
                .as_deref()
                .is_some_and(|current| current != expected)
            {
                let _ = self.run_tool(
                    "reg",
                    &[
                        "add",
                        WINDOWS_RUN_KEY,
                        "/v",
                        WINDOWS_RUN_VALUE,
                        "/t",
                        "REG_SZ",
                        "/d",
                        &expected,
                        "/f",
                    ],
                );
            }
            return;
        }
        let Some(path) = self.service_file_path() else {
            return;
        };
        if !path.is_file() {
            return;
        }
        let expected = match self.platform {
            Platform::Linux => render_systemd_unit(exe, log_path, &self.forwarded_env),
            Platform::Macos => render_launchd_plist(exe, log_path, &self.forwarded_env),
            Platform::Windows | Platform::Unsupported => return,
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

pub fn is_failed(data: &Path) -> bool {
    ServiceEnv::from_env().is_failed(data)
}

pub fn failure_detail(data: &Path) -> String {
    ServiceEnv::from_env().failure_detail(data)
}

pub fn disable_and_stop(data: &Path) -> Result<(), String> {
    ServiceEnv::from_env().disable_and_stop(data)
}

pub fn stop_for_update(data: &Path) -> Result<(), String> {
    ServiceEnv::from_env().stop_for_update(data)
}

pub fn remove(data: &Path) -> Result<(), String> {
    ServiceEnv::from_env().remove(data)
}

pub fn refresh_executable_if_installed(data: &Path, exe: &Path, log_path: &Path) {
    ServiceEnv::from_env().refresh_executable_if_installed(data, exe, log_path)
}

pub fn extract_service_notice(stderr: &str) -> Option<String> {
    let lines: Vec<&str> = stderr.lines().collect();
    let mut found = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index].trim_end();
        if line.starts_with("This peer will start when you log in.") {
            let mut block = line.to_owned();
            if let Some(next) = lines.get(index + 1)
                && next.contains("loginctl enable-linger")
            {
                block.push('\n');
                block.push_str(next.trim_end());
                index += 1;
            }
            found.push(block);
        } else if line.contains("will not start by itself after a reboot.") {
            found.push(line.to_owned());
        }
        index += 1;
    }
    (!found.is_empty()).then(|| found.join("\n"))
}

fn is_systemd_unit_absent(output: &Output) -> bool {
    let stderr = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
    stderr.contains("not loaded")
        || stderr.contains("not found")
        || stderr.contains("does not exist")
        || stderr.contains("no such file")
}

fn is_launchd_service_absent(output: &Output) -> bool {
    if matches!(output.status.code(), Some(3) | Some(113)) {
        return true;
    }
    let stderr = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
    stderr.contains("could not find") || stderr.contains("no such process")
}

fn is_windows_reg_absent(output: &Output) -> bool {
    let stderr = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
    let stdout = String::from_utf8_lossy(&output.stdout).to_ascii_lowercase();
    let combined = format!("{stdout}\n{stderr}");
    combined.contains("unable to find") || combined.contains("not found")
}

fn parse_windows_reg_query(stdout: &str) -> Option<String> {
    for line in stdout.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix(WINDOWS_RUN_VALUE)
            && let Some((_, value)) = rest.split_once("REG_SZ")
        {
            let value = value.trim();
            if !value.is_empty() {
                return Some(value.to_owned());
            }
        }
    }
    None
}

pub fn render_windows_run_command(exe: &Path) -> String {
    format!("\"{}\" peer start", exe.to_string_lossy())
}

fn remove_if_exists(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("could not remove {}: {error}", path.display())),
    }
}

fn run_checked(result: io::Result<Output>, action: &str) -> Result<(), String> {
    run_checked_allowing(result, action, |_| false)
}

fn run_checked_allowing(
    result: io::Result<Output>,
    action: &str,
    allow: impl FnOnce(&Output) -> bool,
) -> Result<(), String> {
    let output = result.map_err(|error| format!("{action}: {error}"))?;
    if output.status.success() || allow(&output) {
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
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        options.mode(0o644);
        let mut file = options.open(&temp)?;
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

fn quote_systemd_env_assignment(key: &str, value: &str) -> String {
    let mut out = String::with_capacity(key.len() + value.len() + 3);
    out.push('"');
    out.push_str(key);
    out.push('=');
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '%' => out.push_str("%%"),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

fn escape_systemd_path(path: &Path) -> String {
    path.to_string_lossy().replace('%', "%%")
}

pub fn render_systemd_unit(exe: &Path, log_path: &Path, env: &BTreeMap<String, String>) -> String {
    let exe_arg = quote_systemd_arg(&exe.to_string_lossy());
    let log_arg = escape_systemd_path(log_path);
    let mut lines = vec![
        "[Unit]".to_owned(),
        "Description=Open Web Corpus peer".to_owned(),
        "After=network-online.target".to_owned(),
        "StartLimitIntervalSec=60".to_owned(),
        "StartLimitBurst=5".to_owned(),
        String::new(),
        "[Service]".to_owned(),
        "Type=simple".to_owned(),
    ];
    for (key, value) in env {
        lines.push(format!(
            "Environment={}",
            quote_systemd_env_assignment(key, value)
        ));
    }
    lines.extend([
        format!("ExecStart=/usr/bin/env -- {exe_arg} peer run"),
        format!("StandardOutput=append:{log_arg}"),
        format!("StandardError=append:{log_arg}"),
        "Restart=on-failure".to_owned(),
        "RestartSec=5".to_owned(),
        "TimeoutStopSec=30".to_owned(),
        String::new(),
        "[Install]".to_owned(),
        "WantedBy=default.target".to_owned(),
        String::new(),
    ]);
    lines.join("\n")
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

pub fn render_launchd_plist(exe: &Path, log_path: &Path, env: &BTreeMap<String, String>) -> String {
    let exe_xml = xml_escape(&exe.to_string_lossy());
    let log_xml = xml_escape(&log_path.to_string_lossy());
    let mut lines = vec![
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>".to_owned(),
        "<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">".to_owned(),
        "<plist version=\"1.0\">".to_owned(),
        "<dict>".to_owned(),
        "  <key>Label</key>".to_owned(),
        format!("  <string>{LAUNCHD_LABEL}</string>"),
        "  <key>ProgramArguments</key>".to_owned(),
        "  <array>".to_owned(),
        format!("    <string>{exe_xml}</string>"),
        "    <string>peer</string>".to_owned(),
        "    <string>run</string>".to_owned(),
        "  </array>".to_owned(),
    ];
    if !env.is_empty() {
        lines.push("  <key>EnvironmentVariables</key>".to_owned());
        lines.push("  <dict>".to_owned());
        for (key, value) in env {
            lines.push(format!("    <key>{}</key>", xml_escape(key)));
            lines.push(format!("    <string>{}</string>", xml_escape(value)));
        }
        lines.push("  </dict>".to_owned());
    }
    lines.extend([
        "  <key>RunAtLoad</key>".to_owned(),
        "  <true/>".to_owned(),
        "  <key>KeepAlive</key>".to_owned(),
        "  <dict>".to_owned(),
        "    <key>SuccessfulExit</key>".to_owned(),
        "    <false/>".to_owned(),
        "  </dict>".to_owned(),
        "  <key>ThrottleInterval</key>".to_owned(),
        "  <integer>5</integer>".to_owned(),
        "  <key>StandardOutPath</key>".to_owned(),
        format!("  <string>{log_xml}</string>"),
        "  <key>StandardErrorPath</key>".to_owned(),
        format!("  <string>{log_xml}</string>"),
        "</dict>".to_owned(),
        "</plist>".to_owned(),
        String::new(),
    ]);
    lines.join("\n")
}

#[cfg(test)]
mod cross_platform_tests {
    use super::*;

    #[test]
    fn windows_run_command_quotes_executable_and_parses_reg_query() {
        let exe = Path::new(r"C:\Users\Priya\AppData\Local\Programs\Open Web Corpus\owc.exe");
        let command = render_windows_run_command(exe);
        assert_eq!(
            command,
            r#""C:\Users\Priya\AppData\Local\Programs\Open Web Corpus\owc.exe" peer start"#
        );
        let query_output = format!(
            "\r\n{WINDOWS_RUN_KEY}\r\n    {WINDOWS_RUN_VALUE}    REG_SZ    {command}\r\n\r\n"
        );
        assert_eq!(parse_windows_reg_query(&query_output), Some(command));
        assert_eq!(parse_windows_reg_query(""), None);
    }

    #[test]
    fn default_data_dir_rejects_other_dirs_on_every_platform() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("base");
        let default = crate::data::default_data_dir(Some(&base)).unwrap();
        fs::create_dir_all(&default).unwrap();
        assert!(is_default_data_dir(&default, Some(&base)));
        assert!(!is_default_data_dir(
            &default.with_file_name("owc-trial"),
            Some(&base)
        ));
        assert!(!is_default_data_dir(&default, None));
    }
}

#[cfg(all(test, unix))]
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
            forwarded_env: BTreeMap::new(),
        };
        (env, data, unit_dir, bin_dir)
    }

    #[test]
    fn systemd_unit_renders_restart_on_failure_env_logs_and_verifies_tricky_paths() {
        let env = BTreeMap::from([
            ("OWC_DIRECT_ONLY".to_owned(), "1".to_owned()),
            ("OWC_NO_UPDATE_CHECK".to_owned(), "1".to_owned()),
            (
                "OWC_TEST_SETTINGS".to_owned(),
                r#"{"a":"100% $x"}"#.to_owned(),
            ),
            ("RUST_LOG".to_owned(), "warn,owc=debug".to_owned()),
        ]);
        let simple = render_systemd_unit(
            Path::new("/home/alice/.local/bin/owc"),
            Path::new("/home/alice/.local/share/owc/peer/run/peer.log"),
            &env,
        );
        assert!(simple.contains("ExecStart=/usr/bin/env -- /home/alice/.local/bin/owc peer run\n"));
        assert!(simple.contains("Environment=\"OWC_DIRECT_ONLY=1\"\n"));
        assert!(simple.contains("Environment=\"OWC_NO_UPDATE_CHECK=1\"\n"));
        assert!(simple.contains("Environment=\"RUST_LOG=warn,owc=debug\"\n"));
        assert!(
            simple
                .contains("StandardOutput=append:/home/alice/.local/share/owc/peer/run/peer.log\n")
        );
        assert!(
            simple
                .contains("StandardError=append:/home/alice/.local/share/owc/peer/run/peer.log\n")
        );
        assert!(simple.contains("Restart=on-failure\n"));
        assert!(simple.contains("RestartSec=5\n"));
        assert!(simple.contains("StartLimitIntervalSec=60\n"));
        assert!(simple.contains("StartLimitBurst=5\n"));
        assert!(simple.contains("WantedBy=default.target\n"));

        let tricky = render_systemd_unit(
            Path::new(r#"/home/O'Brien/my apps/100% $owc "bin"/owc"#),
            Path::new("/home/O'Brien/100%/peer.log"),
            &env,
        );
        assert!(
            tricky.contains(
                r#"ExecStart=/usr/bin/env -- "/home/O'Brien/my apps/100%% $$owc \"bin\"/owc" peer run"#
            ),
            "{tricky}"
        );
        assert!(
            tricky.contains("StandardError=append:/home/O'Brien/100%%/peer.log\n"),
            "{tricky}"
        );

        if cfg!(target_os = "linux")
            && Command::new("systemd-analyze")
                .arg("--version")
                .stdin(Stdio::null())
                .output()
                .is_ok_and(|out| out.status.success())
        {
            let dir = tempfile::tempdir().unwrap();
            let unit = dir.path().join(SYSTEMD_SERVICE_NAME);
            fs::write(&unit, &tricky).unwrap();
            let verify = Command::new("systemd-analyze")
                .args(["--user", "verify"])
                .arg(&unit)
                .stdin(Stdio::null())
                .output()
                .unwrap();
            let stderr = String::from_utf8_lossy(&verify.stderr);
            assert!(verify.status.success(), "{stderr}");
            assert!(
                !stderr.contains("Executable path")
                    && !stderr.contains("Invalid environment")
                    && !stderr.contains("owc.service:"),
                "{stderr}"
            );
        }
    }

    #[test]
    fn launchd_plist_renders_unsuccessful_exit_keepalive_env_and_escapes_xml() {
        let env = BTreeMap::from([
            ("OWC_DIRECT_ONLY".to_owned(), "1".to_owned()),
            ("RUST_LOG".to_owned(), "owc=debug&trace".to_owned()),
        ]);
        let plist = render_launchd_plist(
            Path::new("/Applications/Open Web Corpus & Friends.app/Contents/MacOS/owc"),
            Path::new("/Users/alice/.local/share/owc/peer/run/peer.log"),
            &env,
        );
        assert!(plist.contains("<string>org.openwebcorpus.owc</string>"));
        assert!(plist.contains(
            "<string>/Applications/Open Web Corpus &amp; Friends.app/Contents/MacOS/owc</string>"
        ));
        assert!(plist.contains(
            "  <key>EnvironmentVariables</key>\n  <dict>\n    <key>OWC_DIRECT_ONLY</key>\n    <string>1</string>\n    <key>RUST_LOG</key>\n    <string>owc=debug&amp;trace</string>\n  </dict>"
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
        env.stop_for_update(&custom).unwrap();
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
            &format!(
                r#"echo "systemctl $*" >> "{}"
case "$2" in
  is-active) echo inactive; exit 3 ;;
  is-enabled) echo disabled; exit 1 ;;
esac
exit 0"#,
                log.display()
            ),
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
                assert_eq!(
                    extract_service_notice(&format!("Looking for other peers…\n{notice}\n")),
                    Some(notice)
                );
            }
            other => panic!("expected Managed, got {other:?}"),
        }
        let unit = unit_dir.join(SYSTEMD_SERVICE_NAME);
        assert!(unit.is_file());
        assert!(
            fs::read_to_string(&unit)
                .unwrap()
                .contains("ExecStart=/usr/bin/env -- /home/alice/.local/bin/owc peer run")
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
        assert!(fs::read_to_string(&unit).unwrap().contains(
            "ExecStart=/usr/bin/env -- /home/alice/.local/lib/open-web-corpus/owc peer run"
        ));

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
                assert_eq!(extract_service_notice(&notice), Some(notice));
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
        let loaded = dir.path().join("loaded");
        write_tool(
            &bin_dir,
            "launchctl",
            &format!(
                r#"echo "launchctl $*" >> "{log}"
case "$1" in
  print)
    case "$2" in
      */*/*) [ -f "{loaded}" ] && exit 0 || exit 113 ;;
      *) exit 0 ;;
    esac
    ;;
  bootstrap) touch "{loaded}"; exit 0 ;;
  bootout) rm -f "{loaded}"; exit 0 ;;
esac
exit 0"#,
                log = log.display(),
                loaded = loaded.display(),
            ),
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
    fn failed_systemctl_and_launchctl_operations_return_errors() {
        let dir = tempfile::tempdir().unwrap();
        let (linux, linux_data, linux_units, linux_bin) = test_env(dir.path(), Platform::Linux);
        fs::create_dir_all(&linux_units).unwrap();
        fs::write(linux_units.join(SYSTEMD_SERVICE_NAME), "[Unit]\n").unwrap();

        write_tool(
            &linux_bin,
            "systemctl",
            r#"case "$2" in
  show-environment) exit 0 ;;
  disable) echo "Access denied" >&2; exit 1 ;;
  stop) echo "Failed to stop owc.service: Connection timed out" >&2; exit 1 ;;
esac
exit 0"#,
        );
        let disable_err = linux.disable_and_stop(&linux_data).unwrap_err();
        assert!(disable_err.contains("Access denied"), "{disable_err}");
        let stop_err = linux.stop_for_update(&linux_data).unwrap_err();
        assert!(stop_err.contains("Connection timed out"), "{stop_err}");
        let remove_err = linux.remove(&linux_data).unwrap_err();
        assert!(remove_err.contains("Access denied"), "{remove_err}");
        assert!(linux_units.join(SYSTEMD_SERVICE_NAME).exists());

        let mac_dir = tempfile::tempdir().unwrap();
        let (macos, mac_data, mac_units, mac_bin) = test_env(mac_dir.path(), Platform::Macos);
        fs::create_dir_all(&mac_units).unwrap();
        fs::write(mac_units.join(LAUNCHD_PLIST_NAME), "<plist/>").unwrap();

        write_tool(
            &mac_bin,
            "launchctl",
            r#"case "$1" in
  print)
    case "$2" in
      */*/*) exit 113 ;;
      *) exit 0 ;;
    esac
    ;;
  disable) echo "Permission denied" >&2; exit 1 ;;
  bootout) echo "Boot-out failed: 1: Operation not permitted" >&2; exit 1 ;;
esac
exit 0"#,
        );
        let mac_disable_err = macos.disable_and_stop(&mac_data).unwrap_err();
        assert!(
            mac_disable_err.contains("Permission denied"),
            "{mac_disable_err}"
        );
        let mac_stop_err = macos.stop_for_update(&mac_data).unwrap_err();
        assert!(
            mac_stop_err.contains("Operation not permitted"),
            "{mac_stop_err}"
        );
        let mac_remove_err = macos.remove(&mac_data).unwrap_err();
        assert!(
            mac_remove_err.contains("Permission denied"),
            "{mac_remove_err}"
        );
        assert!(mac_units.join(LAUNCHD_PLIST_NAME).exists());

        write_tool(
            &mac_bin,
            "launchctl",
            r#"case "$1" in
  print)
    case "$2" in
      */*/*) exit 113 ;;
      *) exit 0 ;;
    esac
    ;;
  disable) exit 0 ;;
  bootout) echo "Boot-out failed: 3: No such process" >&2; exit 3 ;;
esac
exit 0"#,
        );
        macos.disable_and_stop(&mac_data).unwrap();
        macos.stop_for_update(&mac_data).unwrap();
        macos.remove(&mac_data).unwrap();
        assert!(!mac_units.join(LAUNCHD_PLIST_NAME).exists());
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

    #[test]
    fn windows_run_entry_registers_refreshes_survives_update_and_removes_on_stop() {
        let dir = tempfile::tempdir().unwrap();
        let (env, data, _unit_dir, bin_dir) = test_env(dir.path(), Platform::Windows);
        let state = dir.path().join("reg-value");
        write_tool(
            &bin_dir,
            "reg",
            &format!(
                r#"state={state}
case "$1" in
  add)
    while [ $# -gt 0 ]; do
      if [ "$1" = "/d" ]; then shift; printf '%s' "$1" > "$state"; exit 0; fi
      shift
    done
    exit 1
    ;;
  query)
    if [ -f "$state" ]; then
      printf '\n%s\n    %s    REG_SZ    %s\n' "$2" "$4" "$(cat "$state")"
      exit 0
    fi
    echo "ERROR: The system was unable to find the specified registry key or value." >&2
    exit 1
    ;;
  delete)
    if [ -f "$state" ]; then rm -f "$state"; exit 0; fi
    echo "ERROR: The system was unable to find the specified registry key or value." >&2
    exit 1
    ;;
esac
exit 1"#,
                state = crate::remote::quote(&state.to_string_lossy()),
            ),
        );

        let exe1 = Path::new(r"C:\Users\Priya\AppData\Local\Programs\owc.exe");
        let exe2 = Path::new(r"C:\Users\Priya\AppData\Local\Programs\Open Web Corpus\owc.exe");
        let log = data.join("peer/run/peer.log");

        assert_eq!(
            env.start(&data, exe1, &log).unwrap(),
            StartOutcome::Registered
        );
        assert_eq!(
            fs::read_to_string(&state).unwrap(),
            render_windows_run_command(exe1)
        );

        env.refresh_executable_if_installed(&data, exe2, &log);
        assert_eq!(
            fs::read_to_string(&state).unwrap(),
            render_windows_run_command(exe2)
        );

        env.stop_for_update(&data).unwrap();
        assert!(state.exists());

        env.disable_and_stop(&data).unwrap();
        assert!(!state.exists());
        env.remove(&data).unwrap();

        write_tool(&bin_dir, "reg", "exit 1");
        match env.start(&data, exe1, &log).unwrap() {
            StartOutcome::Fallback { notice } => {
                assert!(
                    notice.contains("will not start by itself after a reboot"),
                    "{notice}"
                );
            }
            other => panic!("expected Fallback when reg fails, got {other:?}"),
        }
    }
}
