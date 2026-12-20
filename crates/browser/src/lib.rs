use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail, ensure};
use chromiumoxide::browser::{Browser, BrowserConfig};
use chromiumoxide::page::ScreenshotParams;
use futures::StreamExt;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

const PIN: &str = include_str!("../pin.txt");
const RELEASES: &str = "https://github.com/ekkuleivonen/open-web-corpus/releases/download";
const EXECUTABLE: &str = "chrome-headless-shell";
const INSTALLED: &str = ".installed";
const STAGING: &str = ".install-";
const LOCK: &str = ".install.lock";
const PROFILE: &str = "owc-browser-";
const FONTS_CONF: &str = "owc-fonts.conf";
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
        (arch, os) => bail!("no browser is available for {os} on {arch}"),
    })
}

#[derive(Debug)]
pub struct DidNotStart(pub String);

impl std::fmt::Display for DidNotStart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the browser did not start: {}", self.0)
    }
}

impl std::error::Error for DidNotStart {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proof {
    pub page: String,
    pub browser: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Browsers {
    pub home: PathBuf,
    pub archives: String,
    pub pages: Vec<String>,
}

impl Browsers {
    pub fn new(data: &Path) -> Self {
        Self {
            home: std::env::var_os("OWC_BROWSER_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| data.join("browser")),
            archives: std::env::var("OWC_BROWSER_ARCHIVES")
                .unwrap_or_else(|_| format!("{RELEASES}/browser-{}", pin().version)),
            pages: std::env::var("OWC_BROWSER_CHECK_PAGES")
                .map(|pages| {
                    pages
                        .split(',')
                        .map(str::trim)
                        .filter(|page| !page.is_empty())
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_else(|_| CHECK_PAGES.iter().map(|page| page.to_string()).collect()),
        }
    }

    pub fn folder(&self) -> PathBuf {
        self.home.join(pin().version)
    }

    pub fn installed(&self) -> bool {
        let folder = self.folder();
        let Ok((_, sum)) = pin().archive() else {
            return false;
        };
        let Ok(manifest) = std::fs::read_to_string(folder.join(INSTALLED)) else {
            return false;
        };
        let mut lines = manifest.lines();
        if lines.next() != Some(sum) {
            return false;
        }
        let mut listed = false;
        for line in lines {
            let Some((size, path)) = line.split_once(' ') else {
                return false;
            };
            let fits = std::fs::symlink_metadata(folder.join(path))
                .is_ok_and(|meta| meta.is_file() && size.parse() == Ok(meta.len()));
            if !fits {
                return false;
            }
            listed |= path == EXECUTABLE;
        }
        listed
    }

    pub async fn install(&self) -> Result<PathBuf> {
        let (name, sum) = pin().archive()?;
        let folder = self.folder();
        if self.installed() {
            return Ok(folder);
        }
        tokio::fs::create_dir_all(&self.home)
            .await
            .with_context(|| format!("cannot create {}", self.home.display()))?;
        let _lock = lock(&self.home).await?;
        if self.installed() {
            return Ok(folder);
        }
        let staging = tempfile::Builder::new()
            .prefix(STAGING)
            .tempdir_in(&self.home)?;
        let archive = staging.path().join(&name);
        let from = format!("{}/{name}", self.archives.trim_end_matches('/'));
        fetch(&from, &archive)
            .await
            .with_context(|| format!("cannot download the browser from {from}"))?;
        let unpacked = staging.path().join("browser");
        let target = unpacked.clone();
        tokio::task::spawn_blocking(move || {
            unpack(&archive, sum, &target)?;
            std::fs::write(target.join(INSTALLED), manifest(sum, &target)?)?;
            anyhow::Ok(())
        })
        .await??;
        if folder.exists() {
            tokio::fs::remove_dir_all(&folder).await?;
        }
        if let Err(error) = tokio::fs::rename(&unpacked, &folder).await
            && !self.installed()
        {
            return Err(error)
                .with_context(|| format!("cannot move the browser into {}", folder.display()));
        }
        Ok(folder)
    }

    pub async fn uninstall(&self) -> Result<()> {
        let folder = self.folder();
        let _lock = lock(&self.home).await?;
        if folder.exists() {
            tokio::fs::remove_dir_all(&folder)
                .await
                .with_context(|| format!("cannot remove {}", folder.display()))?;
        }
        Ok(())
    }

    pub fn remove_others(&self) -> Result<()> {
        let Ok(entries) = std::fs::read_dir(&self.home) else {
            return Ok(());
        };
        let keep = pin().version;
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name != keep && !name.starts_with('.') && entry.file_type()?.is_dir() {
                std::fs::remove_dir_all(entry.path())?;
            }
        }
        Ok(())
    }

    pub async fn check(&self) -> Result<Proof> {
        ensure!(
            self.installed(),
            "the browser for this release is not installed"
        );
        let folder = self.folder();
        let profiles = std::env::temp_dir();
        sweep_profiles(&profiles);
        let profile = tempfile::Builder::new()
            .prefix(&format!("{PROFILE}{}-", std::process::id()))
            .tempdir_in(&profiles)?;
        let mut config = BrowserConfig::builder()
            .chrome_executable(folder.join(EXECUTABLE))
            .no_sandbox()
            .respect_https_errors()
            .user_data_dir(profile.path())
            .window_size(1280, 800)
            .launch_timeout(PAGE_TIMEOUT);
        if cfg!(target_os = "linux") {
            let fonts = profile.path().join(FONTS_CONF);
            std::fs::write(&fonts, fonts_conf(&folder, profile.path()))?;
            config = config
                .env("LD_LIBRARY_PATH", folder.join("lib").to_string_lossy())
                .env("FONTCONFIG_FILE", fonts.to_string_lossy());
        }
        let (mut browser, mut handler) =
            match Browser::launch(config.build().map_err(|error| anyhow!(error))?).await {
                Ok(launched) => launched,
                Err(error) => return Err(DidNotStart(error.to_string()).into()),
            };
        let events = tokio::spawn(async move { while handler.next().await.is_some() {} });
        let result = prove(&browser, &self.pages).await;
        let closed = tokio::time::timeout(CLOSE_TIMEOUT, async {
            browser.close().await.ok()?;
            browser.wait().await.ok()
        })
        .await;
        if !matches!(closed, Ok(Some(_))) {
            let _ = browser.kill().await;
        }
        events.abort();
        result
    }
}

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

async fn lock(home: &Path) -> Result<File> {
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(home.join(LOCK))
        .with_context(|| format!("cannot open the install lock in {}", home.display()))?;
    loop {
        match rustix::fs::flock(&file, rustix::fs::FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => return Ok(file),
            Err(rustix::io::Errno::WOULDBLOCK) => {
                tokio::time::sleep(Duration::from_millis(100)).await
            }
            Err(error) => return Err(error.into()),
        }
    }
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
                    lines.push(format!("{} {relative}", entry.metadata()?.len()));
                }
            }
        }
    }
    lines.sort();
    lines.insert(0, sum.to_owned());
    Ok(lines.join("\n") + "\n")
}

fn alive(pid: u32) -> bool {
    rustix::process::Pid::from_raw(pid as i32).is_some_and(|pid| {
        !matches!(
            rustix::process::test_kill_process(pid),
            Err(rustix::io::Errno::SRCH)
        )
    })
}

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
    let version = browser.version().await?.product;
    let mut failures = Vec::new();
    for page in pages {
        match tokio::time::timeout(PAGE_TIMEOUT, render(browser, page)).await {
            Ok(Ok(())) => {
                return Ok(Proof {
                    page: page.clone(),
                    browser: version,
                });
            }
            Ok(Err(error)) => failures.push(format!("{page}: {error:#}")),
            Err(_) => failures.push(format!(
                "{page}: no answer within {} s",
                PAGE_TIMEOUT.as_secs()
            )),
        }
    }
    bail!("no check page rendered: {}", failures.join("; "))
}

async fn render(browser: &Browser, url: &str) -> Result<()> {
    let page = browser.new_page("about:blank").await?;
    let result = async {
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
        Ok(())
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
}
