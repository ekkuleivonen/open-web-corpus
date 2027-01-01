mod proxy;
mod render;
mod scripts;

use std::collections::HashSet;
use std::fs::File;
#[cfg(not(windows))]
use std::io::BufRead;
use std::io::{BufReader, Read};
use std::net::{IpAddr, SocketAddr};
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

#[cfg(not(windows))]
use anyhow::anyhow;
use anyhow::{Context, Result, bail, ensure};
use chromiumoxide::browser::Browser;
#[cfg(not(windows))]
use chromiumoxide::browser::BrowserConfig;
use chromiumoxide::cdp::browser_protocol::network::{EventResponseReceived, ResourceType};
use chromiumoxide::page::ScreenshotParams;
use futures::{FutureExt, StreamExt};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use url::Url;

pub use proxy::{
    AddressPolicy, LookupFuture, LoopbackProxy, ProxyLookup, ProxyOptions, SystemLookup,
};
pub use render::{BrowserRunner, RenderPolicy, RenderedPage};

const PIN: &str = include_str!("../pin.txt");
const RELEASES: &str = "https://github.com/ekkuleivonen/open-web-corpus/releases/download";
#[cfg(windows)]
const EXECUTABLE: &str = "chrome-headless-shell.exe";
#[cfg(not(windows))]
const EXECUTABLE: &str = "chrome-headless-shell";
const INSTALLED: &str = ".installed";
const ALLOW_NO_SANDBOX: &str = ".allow-no-sandbox";
const STAGING: &str = ".install-";
const LOCK: &str = ".install.lock";
const USING: &str = ".using-";
const PROFILE: &str = "owc-browser-";
#[cfg(not(windows))]
const FONTS_CONF: &str = "owc-fonts.conf";
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);
const PAGE_TIMEOUT: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const READ_TIMEOUT: Duration = Duration::from_secs(60);

pub const CHECK_PAGES: [&str; 3] = [
    "https://www.wikipedia.org/",
    "https://captive.apple.com/",
    "https://detectportal.firefox.com/success.txt",
];

const PROBE: &str =
    "[location.href, performance.getEntriesByType('navigation')[0]?.responseStatus ?? 0]";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pin {
    pub version: &'static str,
    archives: Vec<(&'static str, &'static str)>,
}

impl Pin {
    fn parse(text: &'static str) -> Result<Self> {
        let mut lines = text.lines().filter(|line| !line.trim().is_empty());
        let version = lines
            .next()
            .context("the browser pin names no version")?
            .trim();
        let archives = lines
            .map(|line| {
                line.split_once("  ")
                    .map(|(sum, name)| (name.trim(), sum.trim()))
                    .with_context(|| format!("unreadable browser pin line: {line}"))
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self { version, archives })
    }

    pub fn archive(&self) -> Result<(String, &'static str)> {
        let name = format!("browser-{}.tar.gz", target()?);
        let sum = self
            .archives
            .iter()
            .find(|(archive, _)| *archive == name)
            .map(|(_, sum)| *sum)
            .with_context(|| {
                format!("browser {} has no archive for this computer", self.version)
            })?;
        Ok((name, sum))
    }
}

pub fn pin() -> Pin {
    Pin::parse(PIN).expect("the built-in browser pin is valid")
}

fn target() -> Result<&'static str> {
    Ok(match (std::env::consts::ARCH, std::env::consts::OS) {
        ("x86_64", "linux") => "x86_64-unknown-linux-gnu",
        ("aarch64", "linux") => "aarch64-unknown-linux-gnu",
        ("x86_64", "macos") => "x86_64-apple-darwin",
        ("aarch64", "macos") => "aarch64-apple-darwin",
        ("x86_64", "windows") => "x86_64-pc-windows-msvc",
        (arch, os) => bail!("no browser is available for {os} on {arch}"),
    })
}

#[derive(Debug)]
pub struct NotInstalled;

impl std::fmt::Display for NotInstalled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the browser for this release is not installed")
    }
}

impl std::error::Error for NotInstalled {}

#[derive(Debug)]
pub struct CheckPageFailed {
    pub detail: String,
    pub cert_date_invalid: bool,
}

impl std::fmt::Display for CheckPageFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "no check page rendered: {}", self.detail)
    }
}

impl std::error::Error for CheckPageFailed {}

#[derive(Debug)]
pub struct DidNotStart(pub String);

impl std::fmt::Display for DidNotStart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the browser did not start: {}", self.0)
    }
}

impl std::error::Error for DidNotStart {}

#[derive(Debug)]
pub struct SandboxUnavailable(pub String);

impl std::fmt::Display for SandboxUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the browser sandbox is unavailable: {}", self.0)
    }
}

impl std::error::Error for SandboxUnavailable {}

pub fn is_sandbox_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    [
        "running as root without --no-sandbox",
        "no usable sandbox",
        "usable sandbox",
        "zygote_host_impl_linux",
        "clone_newuser",
        "user namespace",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proof {
    pub page: String,
    pub browser: String,
    pub clock_difference: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Browsers {
    pub home: PathBuf,
    pub archives: String,
    pub pages: Vec<String>,
    pub allow_no_sandbox: bool,
}

impl Browsers {
    pub fn new(data: &Path) -> Self {
        let home = std::env::var_os("OWC_BROWSER_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| data.join("browser"));
        Self {
            home,
            archives: std::env::var("OWC_BROWSER_ARCHIVES")
                .unwrap_or_else(|_| format!("{RELEASES}/browser-{}", pin().version)),
            pages: std::env::var("OWC_TEST_CHECK_PAGES")
                .map(|pages| {
                    pages
                        .split(',')
                        .map(str::trim)
                        .filter(|page| !page.is_empty())
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_else(|_| CHECK_PAGES.iter().map(|page| page.to_string()).collect()),
            allow_no_sandbox: false,
        }
    }

    pub fn allows_no_sandbox(&self) -> bool {
        self.allow_no_sandbox || self.home.join(ALLOW_NO_SANDBOX).is_file() || env_test_no_sandbox()
    }

    pub fn set_allow_no_sandbox(&self, allow: bool) -> Result<()> {
        std::fs::create_dir_all(&self.home)
            .with_context(|| format!("cannot create {}", self.home.display()))?;
        let marker = self.home.join(ALLOW_NO_SANDBOX);
        if allow {
            std::fs::write(&marker, b"1\n")
                .with_context(|| format!("cannot write {}", marker.display()))?;
        } else {
            match std::fs::remove_file(&marker) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(error)
                        .with_context(|| format!("cannot remove {}", marker.display()));
                }
            }
        }
        Ok(())
    }

    pub fn folder(&self) -> PathBuf {
        self.home.join(pin().version)
    }

    fn listed(&self) -> Option<Vec<(u64, String, String)>> {
        let (_, sum) = pin().archive().ok()?;
        let manifest = std::fs::read_to_string(self.folder().join(INSTALLED)).ok()?;
        let mut lines = manifest.lines();
        if lines.next() != Some(sum) {
            return None;
        }
        let files = lines
            .map(|line| {
                let mut parts = line.splitn(3, ' ');
                Some((
                    parts.next()?.parse().ok()?,
                    parts.next()?.to_owned(),
                    parts.next()?.to_owned(),
                ))
            })
            .collect::<Option<Vec<_>>>()?;
        files
            .iter()
            .any(|(_, _, path)| path == EXECUTABLE)
            .then_some(files)
    }

    pub fn installed(&self) -> bool {
        let folder = self.folder();
        let runs = is_executable(&folder.join(EXECUTABLE));
        runs && self.listed().is_some_and(|files| {
            files.iter().all(|(size, _, path)| {
                std::fs::symlink_metadata(folder.join(path))
                    .is_ok_and(|meta| meta.is_file() && meta.len() == *size)
            })
        })
    }

    pub fn intact(&self) -> bool {
        let folder = self.folder();
        self.installed()
            && self.listed().is_some_and(|files| {
                files
                    .iter()
                    .all(|(_, sum, path)| sha256(&folder.join(path)).is_ok_and(|got| got == *sum))
            })
    }

    pub async fn install(&self) -> Result<PathBuf> {
        self.put(InstallMode::IfMissing).await
    }

    pub async fn reinstall(&self) -> Result<PathBuf> {
        self.put(InstallMode::IfDamaged).await
    }

    pub async fn force_reinstall(&self) -> Result<PathBuf> {
        self.put(InstallMode::Always).await
    }

    async fn put(&self, mode: InstallMode) -> Result<PathBuf> {
        let (name, sum) = pin().archive()?;
        let folder = self.folder();
        let held = self.hold().await?;
        if matches!(mode, InstallMode::IfMissing) && self.installed() {
            return Ok(folder);
        }
        let lock = flock(&self.home.join(LOCK), Lock::Exclusive).await?;
        if !matches!(mode, InstallMode::Always) {
            let browsers = self.clone();
            let done = tokio::task::spawn_blocking(move || match mode {
                InstallMode::IfMissing => browsers.installed(),
                InstallMode::IfDamaged => browsers.intact(),
                InstallMode::Always => false,
            })
            .await?;
            if done {
                return Ok(folder);
            }
        }
        let staging = tempfile::Builder::new()
            .prefix(STAGING)
            .tempdir_in(&self.home)?;
        let archive = staging.path().join(&name);
        let from = format!("{}/{name}", self.archives.trim_end_matches(['/', '\\']));
        fetch(&from, &archive)
            .await
            .with_context(|| format!("cannot download the browser from {from}"))?;
        let into = folder.clone();
        tokio::task::spawn_blocking(move || {
            let _locks = (held, lock);
            let unpacked = staging.path().join("browser");
            unpack(&archive, sum, &unpacked)?;
            std::fs::write(unpacked.join(INSTALLED), manifest(sum, &unpacked)?)?;
            let previous = staging.path().join("previous");
            let replaced = into.symlink_metadata().is_ok();
            if replaced {
                std::fs::rename(&into, &previous)
                    .with_context(|| format!("cannot move {} aside", into.display()))?;
            }
            if let Err(error) = std::fs::rename(&unpacked, &into) {
                let error = anyhow::Error::from(error)
                    .context(format!("cannot move the browser into {}", into.display()));
                if replaced && let Err(restore) = std::fs::rename(&previous, &into) {
                    let kept = staging.keep();
                    return Err(error.context(format!(
                        "and cannot put the old browser back, so it is kept in {}: {restore}",
                        kept.join("previous").display()
                    )));
                }
                return Err(error);
            }
            anyhow::Ok(())
        })
        .await??;
        Ok(folder)
    }

    async fn create_home(&self) -> Result<()> {
        tokio::fs::create_dir_all(&self.home)
            .await
            .with_context(|| format!("cannot create {}", self.home.display()))
    }

    fn using(&self) -> PathBuf {
        self.home.join(format!("{USING}{}", pin().version))
    }

    pub async fn hold(&self) -> Result<File> {
        self.create_home().await?;
        flock(&self.using(), Lock::Shared).await
    }

    pub async fn remove_unused(&self) -> Result<Vec<String>> {
        if !self.home.is_dir() {
            return Ok(Vec::new());
        }
        let lock = flock(&self.home.join(LOCK), Lock::Exclusive).await?;
        let home = self.home.clone();
        tokio::task::spawn_blocking(move || {
            let _lock = lock;
            let ours =
                version(pin().version).context("the pinned browser version is unreadable")?;
            let mut removed = Vec::new();
            for entry in std::fs::read_dir(&home)? {
                let entry = entry?;
                let Some(name) = entry.file_name().to_str().map(String::from) else {
                    continue;
                };
                let folder =
                    std::fs::symlink_metadata(entry.path()).is_ok_and(|meta| meta.is_dir());
                if version(&name).is_none_or(|older| older >= ours) || !folder {
                    continue;
                }
                let using = home.join(format!("{USING}{name}"));
                let Some(_unused) = try_flock(&using, Lock::Exclusive)? else {
                    continue;
                };
                match std::fs::remove_dir_all(entry.path()) {
                    Ok(()) => removed.push(name),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => {
                        return Err(error)
                            .with_context(|| format!("cannot remove {}", entry.path().display()));
                    }
                }
            }
            Ok(removed)
        })
        .await?
    }

    pub async fn probe_online(&self, timeout: Duration, need_clock: bool) -> Result<Option<i64>> {
        let client = reqwest::Client::builder()
            .connect_timeout(timeout)
            .timeout(timeout)
            .build()?;
        let pages: Vec<&str> = self.pages.iter().rev().map(String::as_str).collect();
        let Some((&first, rest)) = pages.split_first() else {
            return Err(CheckPageFailed {
                detail: String::new(),
                cert_date_invalid: false,
            }
            .into());
        };
        let mut rendered = false;
        let mut failures = Vec::new();
        let mut differences: Vec<(String, i64)> = Vec::new();
        match probe_one(&client, first).await {
            Ok(diff) => {
                rendered = true;
                if !need_clock {
                    return Ok(None);
                }
                if let Some((host, seconds)) = diff {
                    if seconds.unsigned_abs() <= CLOCK_LIMIT {
                        return Ok(Some(seconds));
                    }
                    differences.push((host, seconds));
                }
            }
            Err(error) => failures.push(error),
        }
        if !rest.is_empty() {
            let results =
                futures::future::join_all(rest.iter().map(|page| probe_one(&client, page))).await;
            for result in results {
                match result {
                    Ok(diff) => {
                        rendered = true;
                        if !need_clock {
                            return Ok(None);
                        }
                        if let Some((host, seconds)) = diff {
                            if seconds.unsigned_abs() <= CLOCK_LIMIT
                                || differences.iter().any(|(other, previous)| {
                                    *other != host && previous.abs_diff(seconds) <= CLOCK_LIMIT
                                })
                            {
                                return Ok(Some(seconds));
                            }
                            differences.push((host, seconds));
                        }
                    }
                    Err(error) => failures.push(error),
                }
            }
        }
        if need_clock
            && let Some((host, seconds)) = differences.first()
            && differences.iter().all(|(other, _)| other == host)
        {
            return Ok(Some(*seconds));
        }
        if rendered {
            return Ok(None);
        }
        let detail = failures.join("; ");
        let cert_date_invalid = detail.contains("ERR_CERT_DATE_INVALID");
        Err(CheckPageFailed {
            detail,
            cert_date_invalid,
        }
        .into())
    }

    pub async fn check(&self) -> Result<Proof> {
        let policy = check_address_policy(&self.pages);
        self.check_with_policy(policy).await
    }

    fn check_proxy_options(policy: AddressPolicy) -> ProxyOptions {
        let restrict_connect_ports = matches!(policy, AddressPolicy::PublicOnly);
        ProxyOptions {
            policy,
            lookup: Arc::new(SystemLookup),
            max_transfer_bytes: 20 * 1024 * 1024,
            restrict_connect_ports,
            use_system_proxy: true,
        }
    }

    pub async fn check_with_policy(&self, policy: AddressPolicy) -> Result<Proof> {
        if !self.installed() {
            return Err(NotInstalled.into());
        }
        let proxy = LoopbackProxy::start_with_options(Self::check_proxy_options(policy)).await?;
        self.check_with_proxy(proxy).await
    }

    async fn check_with_proxy(&self, proxy: LoopbackProxy) -> Result<Proof> {
        let folder = self.folder();
        let (mut browser, mut handler, _profile) = launch_browser(
            &folder,
            proxy.addr(),
            (1280, 800),
            PAGE_TIMEOUT,
            self.allows_no_sandbox(),
        )
        .await?;
        let events = tokio::spawn(async move { while handler.next().await.is_some() {} });
        let result = prove(&browser, &self.pages).await;
        browser.close_and_wait().await;
        events.abort();
        proxy.shutdown();
        result
    }
}

pub(crate) struct LaunchedBrowser {
    browser: Browser,
    #[cfg(windows)]
    child: Box<dyn process_wrap::tokio::ChildWrapper>,
}

impl Deref for LaunchedBrowser {
    type Target = Browser;

    fn deref(&self) -> &Self::Target {
        &self.browser
    }
}

impl DerefMut for LaunchedBrowser {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.browser
    }
}

impl LaunchedBrowser {
    pub(crate) fn child_pid(&mut self) -> Option<u32> {
        #[cfg(not(windows))]
        {
            self.browser
                .get_mut_child()
                .and_then(|child| child.as_mut_inner().id())
        }
        #[cfg(windows)]
        {
            self.child.id()
        }
    }

    pub(crate) async fn close_and_wait(&mut self) {
        #[cfg(not(windows))]
        {
            let closed = tokio::time::timeout(CLOSE_TIMEOUT, async {
                self.browser.close().await.ok()?;
                self.browser.wait().await.ok()
            })
            .await;
            if !matches!(closed, Ok(Some(_))) {
                let _ = self.browser.kill().await;
            }
        }
        #[cfg(windows)]
        {
            let closed = tokio::time::timeout(CLOSE_TIMEOUT, async {
                self.browser.close().await.ok()?;
                self.child.wait().await.ok()
            })
            .await;
            if !matches!(closed, Ok(Some(_))) {
                self.kill_process().await;
            }
        }
    }

    pub(crate) async fn kill_process(&mut self) {
        #[cfg(not(windows))]
        {
            let _ = self.browser.kill().await;
        }
        #[cfg(windows)]
        {
            let _ = Box::into_pin(self.child.kill()).await;
        }
    }
}

pub(crate) fn env_test_no_sandbox() -> bool {
    std::env::var("OWC_TEST_NO_SANDBOX").is_ok_and(|value| value == "1")
}

#[cfg(not(windows))]
pub(crate) async fn launch_browser(
    folder: &Path,
    proxy_addr: SocketAddr,
    window: (u32, u32),
    timeout: Duration,
    allow_no_sandbox: bool,
) -> Result<(
    LaunchedBrowser,
    chromiumoxide::handler::Handler,
    tempfile::TempDir,
)> {
    let profiles = std::env::temp_dir();
    sweep_profiles(&profiles);
    let make_profile = || {
        tempfile::Builder::new()
            .prefix(&format!("{PROFILE}{}-", std::process::id()))
            .tempdir_in(&profiles)
    };
    let profile = make_profile()?;
    if env_test_no_sandbox() {
        let config = launch_config(folder, profile.path(), proxy_addr, window, timeout, true)?;
        let (browser, handler) = Browser::launch(config)
            .await
            .map_err(|error| DidNotStart(error.to_string()))?;
        return Ok((LaunchedBrowser { browser }, handler, profile));
    }
    let config = launch_config(folder, profile.path(), proxy_addr, window, timeout, false)?;
    match Browser::launch(config).await {
        Ok((browser, handler)) => Ok((LaunchedBrowser { browser }, handler, profile)),
        Err(error) => {
            let mut message = error.to_string();
            if !is_sandbox_error(&message)
                && matches!(error, chromiumoxide::error::CdpError::LaunchExit(..))
                && let Some(probed) = probe_launch_stderr(
                    folder.to_path_buf(),
                    profile.path().to_path_buf(),
                    proxy_addr,
                    false,
                )
                .await
            {
                message = format!("{message}: {probed}");
            }
            if !is_sandbox_error(&message) {
                return Err(DidNotStart(message).into());
            }
            if !allow_no_sandbox {
                return Err(SandboxUnavailable(message).into());
            }
            drop(profile);
            let retry_profile = make_profile()?;
            let retry_config = launch_config(
                folder,
                retry_profile.path(),
                proxy_addr,
                window,
                timeout,
                true,
            )?;
            match Browser::launch(retry_config).await {
                Ok((browser, handler)) => Ok((LaunchedBrowser { browser }, handler, retry_profile)),
                Err(retry_error) => {
                    let mut retry_message = retry_error.to_string();
                    if matches!(retry_error, chromiumoxide::error::CdpError::LaunchExit(..))
                        && let Some(probed) = probe_launch_stderr(
                            folder.to_path_buf(),
                            retry_profile.path().to_path_buf(),
                            proxy_addr,
                            true,
                        )
                        .await
                    {
                        retry_message = format!("{retry_message}: {probed}");
                    }
                    Err(DidNotStart(retry_message).into())
                }
            }
        }
    }
}

#[cfg(windows)]
pub(crate) async fn launch_browser(
    folder: &Path,
    proxy_addr: SocketAddr,
    window: (u32, u32),
    timeout: Duration,
    _allow_no_sandbox: bool,
) -> Result<(
    LaunchedBrowser,
    chromiumoxide::handler::Handler,
    tempfile::TempDir,
)> {
    let profiles = std::env::temp_dir();
    let profile = tempfile::Builder::new()
        .prefix(&format!("{PROFILE}{}-", std::process::id()))
        .tempdir_in(&profiles)?;
    let (launched, handler) = launch_windows_once(
        folder,
        profile.path(),
        proxy_addr,
        window,
        timeout,
        env_test_no_sandbox(),
    )
    .await
    .map_err(DidNotStart)?;
    Ok((launched, handler, profile))
}

#[cfg(windows)]
async fn launch_windows_once(
    folder: &Path,
    profile: &Path,
    proxy_addr: SocketAddr,
    window: (u32, u32),
    timeout: Duration,
    no_sandbox: bool,
) -> std::result::Result<(LaunchedBrowser, chromiumoxide::handler::Handler), String> {
    use chromiumoxide::handler::{HandlerConfig, viewport::Viewport};
    use process_wrap::tokio::{CommandWrap, CreationFlags, JobObject, KillOnDrop};
    use tokio::io::AsyncBufReadExt;

    let executable = folder.join(EXECUTABLE);
    let mut args = vec![
        "--remote-debugging-port=0".to_owned(),
        format!("--user-data-dir={}", profile.display()),
        format!("--window-size={},{}", window.0, window.1),
        format!("--proxy-server=http://{proxy_addr}"),
        "--proxy-bypass-list=<-loopback>".to_owned(),
        "--disable-extensions".to_owned(),
        "--headless".to_owned(),
        "--hide-scrollbars".to_owned(),
        "--mute-audio".to_owned(),
        "--force-gpu-mem-available-mb=64".to_owned(),
        "--force-webrtc-ip-handling-policy=disable_non_proxied_udp".to_owned(),
        "--disable-background-networking".to_owned(),
        "--enable-features=NetworkService,NetworkServiceInProcess".to_owned(),
        "--disable-background-timer-throttling".to_owned(),
        "--disable-backgrounding-occluded-windows".to_owned(),
        "--disable-breakpad".to_owned(),
        "--disable-client-side-phishing-detection".to_owned(),
        "--disable-component-extensions-with-background-pages".to_owned(),
        "--disable-default-apps".to_owned(),
        "--disable-dev-shm-usage".to_owned(),
        "--disable-features=TranslateUI".to_owned(),
        "--disable-hang-monitor".to_owned(),
        "--disable-ipc-flooding-protection".to_owned(),
        "--disable-popup-blocking".to_owned(),
        "--disable-prompt-on-repost".to_owned(),
        "--disable-renderer-backgrounding".to_owned(),
        "--disable-sync".to_owned(),
        "--force-color-profile=srgb".to_owned(),
        "--metrics-recording-only".to_owned(),
        "--no-first-run".to_owned(),
        "--enable-automation".to_owned(),
        "--password-store=basic".to_owned(),
        "--use-mock-keychain".to_owned(),
        "--enable-blink-features=IdleDetection".to_owned(),
        "--lang=en_US".to_owned(),
    ];
    if no_sandbox {
        args.push("--no-sandbox".to_owned());
        args.push("--disable-setuid-sandbox".to_owned());
    }

    let mut command = CommandWrap::with_new(&executable, |cmd| {
        cmd.args(&args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped());
    });
    command.wrap(CreationFlags(CREATE_NO_WINDOW));
    command.wrap(KillOnDrop);
    command.wrap(JobObject);
    let mut child = command.spawn().map_err(|error| error.to_string())?;

    let stderr = child
        .stderr()
        .take()
        .ok_or_else(|| "browser stderr was not piped".to_owned())?;
    let mut reader = tokio::io::BufReader::new(stderr);
    let mut collected = Vec::new();
    let deadline = tokio::time::sleep(timeout);
    tokio::pin!(deadline);

    let ws_url = loop {
        let mut line = Vec::new();
        tokio::select! {
            _ = &mut deadline => {
                let _ = Box::into_pin(child.kill()).await;
                let detail = String::from_utf8_lossy(&collected).trim().to_owned();
                return Err(if detail.is_empty() {
                    "timed out waiting for browser debugging port".to_owned()
                } else {
                    format!("timed out waiting for browser debugging port: {detail}")
                });
            }
            status = child.wait() => {
                let detail = String::from_utf8_lossy(&collected).trim().to_owned();
                return Err(match status {
                    Ok(code) if detail.is_empty() => format!("browser exited with {code}"),
                    Ok(code) => format!("browser exited with {code}: {detail}"),
                    Err(error) => error.to_string(),
                });
            }
            read = reader.read_until(b'\n', &mut line) => {
                match read {
                    Ok(0) => {
                        let _ = Box::into_pin(child.kill()).await;
                        let detail = String::from_utf8_lossy(&collected).trim().to_owned();
                        return Err(if detail.is_empty() {
                            "browser closed stderr before listening".to_owned()
                        } else {
                            format!("browser closed stderr before listening: {detail}")
                        });
                    }
                    Ok(_) => {
                        if collected.len() < 16 * 1024 {
                            collected.extend_from_slice(&line);
                        }
                        if let Ok(text) = std::str::from_utf8(&line)
                            && let Some((_, ws)) = text.rsplit_once("listening on ")
                        {
                            let ws = ws.trim();
                            if ws.starts_with("ws") && ws.contains("devtools/browser") {
                                break ws.to_owned();
                            }
                        }
                    }
                    Err(error) => {
                        let _ = Box::into_pin(child.kill()).await;
                        return Err(error.to_string());
                    }
                }
            }
        }
    };

    let config = HandlerConfig {
        ignore_https_errors: false,
        viewport: Some(Viewport {
            width: window.0,
            height: window.1,
            ..Default::default()
        }),
        ..HandlerConfig::default()
    };
    let (browser, handler) = match Browser::connect_with_config(ws_url, config).await {
        Ok(connected) => connected,
        Err(error) => {
            let _ = Box::into_pin(child.kill()).await;
            return Err(error.to_string());
        }
    };
    Ok((LaunchedBrowser { browser, child }, handler))
}

#[cfg(not(windows))]
async fn probe_launch_stderr(
    folder: PathBuf,
    profile: PathBuf,
    proxy_addr: SocketAddr,
    no_sandbox: bool,
) -> Option<String> {
    tokio::task::spawn_blocking(move || {
        let mut command = std::process::Command::new(folder.join(EXECUTABLE));
        command
            .arg(format!("--user-data-dir={}", profile.display()))
            .arg("--remote-debugging-port=0")
            .arg(format!("--proxy-server=http://{proxy_addr}"))
            .arg("--proxy-bypass-list=<-loopback>")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped());
        if no_sandbox {
            command.arg("--no-sandbox");
        }
        if cfg!(target_os = "linux") {
            let fonts = profile.join(FONTS_CONF);
            let _ = std::fs::write(&fonts, fonts_conf(&folder, &profile));
            command
                .env("LD_LIBRARY_PATH", folder.join("lib"))
                .env("FONTCONFIG_FILE", &fonts);
        }
        let mut child = command.spawn().ok()?;
        let stderr = child.stderr.take()?;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stderr);
            let mut collected = String::new();
            let mut line = String::new();
            while collected.len() < 16 * 1024 {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let listening = line.contains("DevTools listening on");
                        collected.push_str(&line);
                        if listening {
                            break;
                        }
                    }
                }
            }
            let _ = tx.send(collected);
        });
        let collected = rx.recv_timeout(Duration::from_secs(3)).ok();
        let _ = child.kill();
        let _ = child.wait();
        collected
            .map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty())
    })
    .await
    .ok()
    .flatten()
}

#[cfg(not(windows))]
fn launch_config(
    folder: &Path,
    profile: &Path,
    proxy_addr: SocketAddr,
    window: (u32, u32),
    timeout: Duration,
    no_sandbox: bool,
) -> Result<BrowserConfig> {
    let mut config = BrowserConfig::builder()
        .chrome_executable(folder.join(EXECUTABLE))
        .respect_https_errors()
        .user_data_dir(profile)
        .window_size(window.0, window.1)
        .launch_timeout(timeout)
        .arg(("proxy-server", format!("http://{proxy_addr}").as_str()))
        .arg(("proxy-bypass-list", "<-loopback>"))
        .arg(("force-gpu-mem-available-mb", "64"))
        .arg(("force-webrtc-ip-handling-policy", "disable_non_proxied_udp"));
    if no_sandbox {
        config = config.no_sandbox();
    }
    if cfg!(target_os = "linux") {
        let fonts = profile.join(FONTS_CONF);
        std::fs::write(&fonts, fonts_conf(folder, profile))?;
        config = config
            .env("LD_LIBRARY_PATH", folder.join("lib").to_string_lossy())
            .env("FONTCONFIG_FILE", fonts.to_string_lossy());
    }
    config.build().map_err(|error| anyhow!(error))
}

fn check_address_policy(pages: &[String]) -> AddressPolicy {
    if std::env::var_os("OWC_TEST_CHECK_PAGES").is_some() {
        return AddressPolicy::AllowLoopback;
    }
    let allowed_loopback: HashSet<SocketAddr> = pages
        .iter()
        .filter_map(|page| {
            let parsed = Url::parse(page).ok()?;
            let raw_host = parsed.host_str()?;
            let host = raw_host
                .strip_prefix('[')
                .and_then(|value| value.strip_suffix(']'))
                .unwrap_or(raw_host);
            let ip: IpAddr = host.parse().ok()?;
            let port = parsed.port_or_known_default()?;
            ip.is_loopback().then_some(SocketAddr::new(ip, port))
        })
        .collect();
    if allowed_loopback.is_empty() {
        AddressPolicy::PublicOnly
    } else {
        AddressPolicy::custom(move |addr| {
            owc_address::is_public(addr.ip()) || allowed_loopback.contains(&addr)
        })
    }
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| {
        meta.is_file() && std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o111 != 0
    })
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.is_file())
}

#[cfg(unix)]
pub fn sweep_profiles(profiles: &Path) {
    let Ok(entries) = std::fs::read_dir(profiles) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(owner) = name
            .to_str()
            .and_then(|name| name.strip_prefix(PROFILE))
            .and_then(|rest| rest.split_once('-'))
            .and_then(|(pid, _)| pid.parse::<u32>().ok())
        else {
            continue;
        };
        let mine = entry.metadata().is_ok_and(|meta| {
            std::os::unix::fs::MetadataExt::uid(&meta) == rustix::process::getuid().as_raw()
        });
        if !mine || owner == std::process::id() || alive(owner) {
            continue;
        }
        let profile = entry.path();
        let left: Vec<u32> = using(&profile)
            .into_iter()
            .filter(|pid| *pid != std::process::id())
            .collect();
        for pid in &left {
            if let Some(pid) = rustix::process::Pid::from_raw(*pid as i32) {
                let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
            }
        }
        for _ in 0..100 {
            if !left.iter().any(|pid| alive(*pid)) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = std::fs::remove_dir_all(profile);
    }
}

#[cfg(not(unix))]
pub fn sweep_profiles(_profiles: &Path) {}

#[derive(Clone, Copy)]
enum InstallMode {
    IfMissing,
    IfDamaged,
    Always,
}

#[derive(Clone, Copy)]
enum Lock {
    Shared,
    Exclusive,
}

fn open(path: &Path, kind: Lock) -> Result<File> {
    match kind {
        Lock::Exclusive => File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path),
        Lock::Shared => match File::open(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => File::options()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(path),
            opened => opened,
        },
    }
    .with_context(|| format!("cannot open {}", path.display()))
}

fn try_flock(path: &Path, kind: Lock) -> Result<Option<File>> {
    let file = open(path, kind)?;
    let locked = match kind {
        Lock::Shared => file.try_lock_shared(),
        Lock::Exclusive => file.try_lock(),
    };
    match locked {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(error)) => Err(error.into()),
    }
}

async fn flock(path: &Path, kind: Lock) -> Result<File> {
    loop {
        if let Some(file) = try_flock(path, kind)? {
            return Ok(file);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn version(name: &str) -> Option<[u64; 4]> {
    let parts = name
        .split('.')
        .map(|part| {
            (!part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
                .then(|| part.parse().ok())
                .flatten()
        })
        .collect::<Option<Vec<u64>>>()?;
    parts.try_into().ok()
}

fn manifest(sum: &str, folder: &Path) -> Result<String> {
    let mut lines = Vec::new();
    let mut folders = vec![folder.to_owned()];
    while let Some(current) = folders.pop() {
        for entry in std::fs::read_dir(&current)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                folders.push(entry.path());
            } else if kind.is_file() {
                let path = entry.path();
                let relative = path.strip_prefix(folder)?.to_string_lossy().into_owned();
                if relative != INSTALLED && !relative.contains('\n') {
                    lines.push(format!(
                        "{} {} {relative}",
                        entry.metadata()?.len(),
                        sha256(&path)?
                    ));
                }
            }
        }
    }
    lines.sort();
    lines.insert(0, sum.to_owned());
    Ok(lines.join("\n") + "\n")
}

#[cfg(unix)]
fn alive(pid: u32) -> bool {
    rustix::process::Pid::from_raw(pid as i32).is_some_and(|pid| {
        !matches!(
            rustix::process::test_kill_process(pid),
            Err(rustix::io::Errno::SRCH)
        )
    })
}

#[cfg(not(windows))]
fn fonts_conf(folder: &Path, profile: &Path) -> String {
    let path = |path: PathBuf| {
        path.to_string_lossy()
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    format!(
        "<?xml version=\"1.0\"?>\n<!DOCTYPE fontconfig SYSTEM \"urn:fontconfig:fonts.dtd\">\n<fontconfig>\n  <dir>{}</dir>\n  <cachedir>{}</cachedir>\n</fontconfig>\n",
        path(folder.join("fonts")),
        path(profile.join("fontcache"))
    )
}

#[cfg(unix)]
fn using(profile: &Path) -> Vec<u32> {
    let wanted = format!("--user-data-dir={}", profile.to_string_lossy());
    let processes: Vec<(u32, String)> = if cfg!(target_os = "linux") {
        std::fs::read_dir("/proc")
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let pid = entry.file_name().to_str()?.parse().ok()?;
                let executable = std::fs::read_link(entry.path().join("exe")).ok()?;
                let name = executable.file_name()?.to_string_lossy();
                if name.strip_suffix(" (deleted)").unwrap_or(&name) != EXECUTABLE {
                    return None;
                }
                let command = std::fs::read(entry.path().join("cmdline")).ok()?;
                Some((pid, String::from_utf8_lossy(&command).replace('\0', " ")))
            })
            .collect()
    } else {
        std::process::Command::new("ps")
            .args(["-axo", "pid=,command="])
            .output()
            .map(|output| {
                String::from_utf8_lossy(&output.stdout)
                    .lines()
                    .filter_map(|line| {
                        let (pid, command) = line.trim_start().split_once(' ')?;
                        let command = command.trim_start();
                        let executable = command.split(" --").next()?;
                        (Path::new(executable).file_name() == Some(EXECUTABLE.as_ref()))
                            .then(|| Some((pid.parse().ok()?, command.to_owned())))?
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    processes
        .into_iter()
        .filter(|(_, command)| names(command.trim_end(), &wanted))
        .map(|(pid, _)| pid)
        .collect()
}

#[cfg(any(unix, test))]
fn names(command: &str, argument: &str) -> bool {
    command.match_indices(argument).any(|(at, _)| {
        let before = command[..at].chars().next_back();
        let after = command[at + argument.len()..].chars().next();
        matches!(before, None | Some(' ')) && matches!(after, None | Some(' '))
    })
}

async fn fetch(from: &str, to: &Path) -> Result<()> {
    let mut out = tokio::fs::File::create(to).await?;
    if from.starts_with("https://") || from.starts_with("http://") {
        let client = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(READ_TIMEOUT)
            .build()?;
        let mut response = client.get(from).send().await?.error_for_status()?;
        while let Some(chunk) = response.chunk().await? {
            out.write_all(&chunk).await?;
        }
    } else {
        let mut file = tokio::fs::File::open(from).await?;
        tokio::io::copy(&mut file, &mut out).await?;
    }
    out.flush().await?;
    Ok(())
}

fn unpack(archive: &Path, expected: &str, target: &Path) -> Result<()> {
    let actual = sha256(archive)?;
    ensure!(
        actual == expected,
        "the browser archive does not match its pin: expected {expected}, got {actual}"
    );
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(BufReader::new(File::open(
        archive,
    )?)));
    tar.set_preserve_permissions(true);
    tar.unpack(target)?;
    ensure!(
        target.join(EXECUTABLE).is_file(),
        "the browser archive has no {EXECUTABLE}"
    );
    Ok(())
}

fn sha256(path: &Path) -> Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 1 << 20];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

async fn prove(browser: &Browser, pages: &[String]) -> Result<Proof> {
    let version = browser
        .version()
        .await
        .map_err(|error| DidNotStart(error.to_string()))?
        .product;
    if version.rsplit('/').next() != Some(pin().version) {
        return Err(DidNotStart(format!(
            "the browser reports {version}, not the pinned {}",
            pin().version
        ))
        .into());
    }
    let mut failures = Vec::new();
    let mut rendered = None;
    let mut differences: Vec<(String, i64, &String)> = Vec::new();
    for page in pages {
        match tokio::time::timeout(PAGE_TIMEOUT, render(browser, page)).await {
            Ok(Ok(difference)) => {
                rendered.get_or_insert(page);
                if let Some((host, seconds)) = difference {
                    if seconds.unsigned_abs() <= CLOCK_LIMIT
                        || differences.iter().any(|(other, previous, _)| {
                            *other != host && previous.abs_diff(seconds) <= CLOCK_LIMIT
                        })
                    {
                        return Ok(Proof {
                            page: page.clone(),
                            browser: version,
                            clock_difference: Some(seconds),
                        });
                    }
                    differences.push((host, seconds, page));
                }
            }
            Ok(Err(error)) if error.is::<DidNotStart>() => return Err(error),
            Ok(Err(error)) => failures.push(format!("{page}: {error:#}")),
            Err(_) => failures.push(format!(
                "{page}: no answer within {} s",
                PAGE_TIMEOUT.as_secs()
            )),
        }
    }
    if let Some((host, seconds, page)) = differences.first()
        && differences.iter().all(|(other, _, _)| other == host)
    {
        return Ok(Proof {
            page: (*page).clone(),
            browser: version,
            clock_difference: Some(*seconds),
        });
    }
    if let Some(page) = rendered {
        return Ok(Proof {
            page: page.clone(),
            browser: version,
            clock_difference: None,
        });
    }
    let detail = failures.join("; ");
    let cert_date_invalid = detail.contains("ERR_CERT_DATE_INVALID");
    Err(CheckPageFailed {
        detail,
        cert_date_invalid,
    }
    .into())
}

pub const CLOCK_LIMIT: u64 = 5 * 60;

async fn probe_one(client: &reqwest::Client, page: &str) -> Result<Option<(String, i64)>, String> {
    let response = client
        .get(page)
        .send()
        .await
        .map_err(|error| format!("{page}: {error:#}"))?;
    let received = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let final_url = response.url().as_str().to_owned();
    let status = response.status();
    if page.starts_with("https://") && !final_url.starts_with("https://") {
        return Err(format!("{page}: ended at {final_url}, which is not HTTPS"));
    }
    if !status.is_success() {
        return Err(format!(
            "{final_url}: answered with status {}",
            status.as_u16()
        ));
    }
    let headers: Vec<(String, String)> = response
        .headers()
        .iter()
        .filter_map(|(name, value)| {
            value
                .to_str()
                .ok()
                .map(|value| (name.as_str().to_owned(), value.to_owned()))
        })
        .collect();
    let host = response.url().host_str().map(str::to_owned);
    let difference = clock_difference(received, &headers);
    Ok(host.zip(difference))
}

fn clock_difference(received: i64, headers: &[(String, String)]) -> Option<i64> {
    let mut date = None;
    let mut age = None;
    for (name, value) in headers {
        if name.eq_ignore_ascii_case("date") {
            if date.is_some() {
                return None;
            }
            date = Some(httpdate::parse_http_date(value).ok()?);
        } else if name.eq_ignore_ascii_case("age") {
            if age.is_some() || !value.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            age = Some(value.parse::<u32>().ok()?);
        }
    }
    let date = date?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    Some(received - date as i64 - i64::from(age.unwrap_or(0)))
}

async fn render(browser: &Browser, url: &str) -> Result<Option<(String, i64)>> {
    let page = browser
        .new_page("about:blank")
        .await
        .map_err(|error| DidNotStart(error.to_string()))?;
    let result = async {
        let main = page.mainframe().await?;
        let mut events = page.event_listener::<EventResponseReceived>().await?;
        page.goto(url).await?;
        let (location, status): (String, u16) = page.evaluate(PROBE).await?.into_value()?;
        ensure!(
            !url.starts_with("https://") || location.starts_with("https://"),
            "{url} ended at {location}, which is not HTTPS"
        );
        ensure!(
            (200..300).contains(&status),
            "{location} answered with status {status}"
        );
        let png = page.screenshot(ScreenshotParams::builder().build()).await?;
        ensure!(!blank(&png)?, "{location} rendered a blank page");
        while let Some(Some(event)) = events.next().now_or_never() {
            if event.r#type == ResourceType::Document
                && event.frame_id == main
                && event.response.url == location
            {
                let headers = render::parse_cdp_headers(&event.response.headers);
                let host = Url::parse(&location)?.host_str().map(str::to_owned);
                let difference = event
                    .response
                    .response_time
                    .as_ref()
                    .and_then(|at| clock_difference((at.inner() / 1000.0) as i64, &headers));
                return Ok(host.zip(difference));
            }
        }
        Ok(None)
    }
    .await;
    let _ = page.close().await;
    result
}

fn blank(png: &[u8]) -> Result<bool> {
    let mut reader = png::Decoder::new(std::io::Cursor::new(png)).read_info()?;
    let mut pixels = vec![
        0;
        reader
            .output_buffer_size()
            .context("the screenshot is too large")?
    ];
    let frame = reader.next_frame(&mut pixels)?;
    let step = frame.color_type.samples() * usize::from(frame.bit_depth as u8).div_ceil(8);
    let pixels = &pixels[..frame.buffer_size()];
    let Some(first) = pixels.get(..step) else {
        return Ok(true);
    };
    Ok(pixels.chunks_exact(step).all(|pixel| pixel == first))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn the_browser_receives_the_proxy_routing_and_drawing_limits() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;

        let folder = tempfile::tempdir()?;
        let executable = folder.path().join(EXECUTABLE);
        std::fs::write(&executable, "#!/bin/sh\nprintf '%s\\n' \"$@\" >&2\n")?;
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700))?;
        let config = launch_config(
            folder.path(),
            folder.path(),
            "127.0.0.1:1234".parse()?,
            (1280, 800),
            PAGE_TIMEOUT,
            false,
        )?;
        let output = config.launch()?.into_inner().wait_with_output().await?;
        assert!(output.status.success());
        let args = String::from_utf8(output.stderr)?;
        assert!(!args.lines().any(|arg| arg.starts_with("----")), "{args}");
        for expected in [
            "--proxy-server=http://127.0.0.1:1234",
            "--proxy-bypass-list=<-loopback>",
            "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
            "--force-gpu-mem-available-mb=64",
        ] {
            assert!(args.lines().any(|arg| arg == expected), "{args}");
        }
        Ok(())
    }

    #[test]
    fn a_profile_argument_is_found_whole_in_either_form_of_a_command_line() {
        let argument = "--user-data-dir=/tmp/my files/owc-browser-7-x";
        let separate = "/b/chrome-headless-shell --headless --user-data-dir=/tmp/my files/owc-browser-7-x about:blank";
        let rewritten =
            "/b/chrome-headless-shell --headless --user-data-dir=/tmp/my files/owc-browser-7-x";
        assert!(names(separate, argument));
        assert!(names(rewritten, argument));
        assert!(!names(
            "/b/chrome-headless-shell --user-data-dir=/tmp/my files/owc-browser-7-xy",
            argument
        ));
        assert!(!names(
            "/b/chrome-headless-shell x--user-data-dir=/tmp/my files/owc-browser-7-x",
            argument
        ));
    }

    #[test]
    fn every_pinned_archive_gets_a_manifest_that_names_its_checksum_first() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join(EXECUTABLE), "browser").unwrap();
        std::fs::create_dir(folder.path().join("fonts")).unwrap();
        std::fs::write(folder.path().join("fonts/Sans.ttf"), "font").unwrap();
        for (archive, sum) in pin().archives {
            let manifest = manifest(sum, folder.path()).unwrap();
            assert_eq!(manifest.lines().next(), Some(sum), "{archive}");
            assert_eq!(manifest.lines().count(), 3, "{archive}");
        }
    }

    #[test]
    fn the_pin_names_an_archive_for_every_released_target() {
        let pin = pin();
        for target in [
            "x86_64-unknown-linux-gnu",
            "aarch64-unknown-linux-gnu",
            "x86_64-apple-darwin",
            "aarch64-apple-darwin",
            "x86_64-pc-windows-msvc",
        ] {
            let name = format!("browser-{target}.tar.gz");
            assert!(
                pin.archives
                    .iter()
                    .any(|(archive, sum)| *archive == name && sum.len() == 64),
                "{name} is missing from crates/browser/pin.txt"
            );
        }
    }

    #[test]
    fn sandbox_error_classifier_matches_chromium_sandbox_failures() {
        assert!(is_sandbox_error(
            "Running as root without --no-sandbox is not supported"
        ));
        assert!(is_sandbox_error(
            "FATAL:zygote_host_impl_linux.cc(128)] No usable sandbox!"
        ));
        assert!(is_sandbox_error(
            "clone(CLONE_NEWUSER) failed: Operation not permitted"
        ));
        assert!(is_sandbox_error(
            "Failed to move to new namespace: user namespace blocked by AppArmor"
        ));
        assert!(!is_sandbox_error("cannot find shared library libgbm.so.1"));
        assert!(!is_sandbox_error("timed out reading browser version"));
    }

    #[test]
    fn allow_no_sandbox_marker_persists_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("browser");
        let browsers = Browsers {
            home: home.clone(),
            archives: String::new(),
            pages: Vec::new(),
            allow_no_sandbox: false,
        };
        assert!(!browsers.allows_no_sandbox());
        assert!(!home.join(ALLOW_NO_SANDBOX).exists());

        browsers.set_allow_no_sandbox(true).unwrap();
        assert!(home.join(ALLOW_NO_SANDBOX).is_file());
        assert!(browsers.allows_no_sandbox());

        browsers.set_allow_no_sandbox(false).unwrap();
        assert!(!home.join(ALLOW_NO_SANDBOX).exists());
        assert!(!browsers.allows_no_sandbox());

        browsers.set_allow_no_sandbox(false).unwrap();
        assert!(!home.join(ALLOW_NO_SANDBOX).exists());
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_job_object_terminates_browser_child_tree_on_drop() {
        use process_wrap::tokio::{CommandWrap, CreationFlags, JobObject, KillOnDrop};

        let mut command = CommandWrap::with_new("powershell.exe", |cmd| {
            cmd.args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "$p = Start-Process -FilePath 'powershell.exe' -ArgumentList '-NoProfile','-NonInteractive','-Command','Start-Sleep -Seconds 60' -WindowStyle Hidden -PassThru; Write-Output $p.Id; Start-Sleep -Seconds 60",
            ])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        });
        command.wrap(CreationFlags(CREATE_NO_WINDOW));
        command.wrap(KillOnDrop);
        command.wrap(JobObject);
        let mut child = command.spawn().unwrap();
        let stdout = child.stdout().take().unwrap();
        let mut line = String::new();
        tokio::io::AsyncBufReadExt::read_line(&mut tokio::io::BufReader::new(stdout), &mut line)
            .await
            .unwrap();
        let grandchild_pid: u32 = line.trim().parse().expect("grandchild PID missing");

        drop(child);

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let check = std::process::Command::new("powershell.exe")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    &format!("if (Get-Process -Id {grandchild_pid} -ErrorAction SilentlyContinue) {{ exit 1 }} else {{ exit 0 }}"),
                ])
                .status()
                .unwrap();
            if check.success() {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "grandchild process {grandchild_pid} survived JobObject drop"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    #[tokio::test]
    async fn browser_check_uses_system_proxy_and_renders_through_upstream_proxy() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        use hyper_util::client::proxy::matcher::Matcher;
        use tokio::io::AsyncReadExt;
        use tokio::net::TcpListener;

        let opts = Browsers::check_proxy_options(AddressPolicy::PublicOnly);
        assert!(opts.use_system_proxy);
        assert!(opts.restrict_connect_ports);

        let home = std::env::var("OWC_BROWSER_HOME").expect("OWC_BROWSER_HOME must be set");
        let browsers = Browsers {
            home: PathBuf::from(home),
            archives: String::new(),
            pages: vec!["http://check.invalid/ok".to_owned()],
            allow_no_sandbox: std::env::var("OWC_TEST_NO_SANDBOX").is_ok(),
        };
        assert!(
            browsers.installed(),
            "browser {} must be installed in OWC_BROWSER_HOME",
            pin().version
        );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let server_hits = Arc::clone(&hits);
        let server = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let hits = Arc::clone(&server_hits);
                tokio::spawn(async move {
                    let mut buf = Vec::with_capacity(1024);
                    let mut chunk = [0u8; 1024];
                    loop {
                        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                        let Ok(n) = stream.read(&mut chunk).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                    }
                    let head = String::from_utf8_lossy(&buf);
                    let body = "<!doctype html><html><body><h1>Proxy Check OK</h1></body></html>";
                    if head.starts_with("GET http://check.invalid/ok ") {
                        hits.fetch_add(1, Ordering::Relaxed);
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(resp.as_bytes()).await;
                    } else {
                        let _ = stream
                            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await;
                    }
                    let _ = stream.shutdown().await;
                });
            }
        });

        let matcher = Arc::new(
            Matcher::builder()
                .http(format!("http://{proxy_addr}"))
                .build(),
        );
        let proxy = LoopbackProxy::start_with_matcher(opts, matcher)
            .await
            .unwrap();
        let proof = browsers.check_with_proxy(proxy).await.unwrap();
        assert!(
            proof.browser.ends_with(pin().version),
            "unexpected browser version: {}",
            proof.browser
        );
        assert!(hits.load(Ordering::Relaxed) >= 1);
        server.abort();
    }
}
