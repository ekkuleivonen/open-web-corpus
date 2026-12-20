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
const PAGE_TIMEOUT: Duration = Duration::from_secs(30);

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
        folder.join(EXECUTABLE).is_file()
            && std::fs::read_to_string(folder.join(INSTALLED)).is_ok_and(|text| text.trim() == sum)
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
        tokio::task::spawn_blocking(move || unpack(&archive, sum, &target)).await??;
        tokio::fs::write(unpacked.join(INSTALLED), sum).await?;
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

    pub fn remove_others(&self) -> Result<()> {
        let Ok(entries) = std::fs::read_dir(&self.home) else {
            return Ok(());
        };
        let keep = pin().version;
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name != keep && !name.starts_with(STAGING) && entry.file_type()?.is_dir() {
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
        let profile = tempfile::tempdir()?;
        let mut config = BrowserConfig::builder()
            .chrome_executable(folder.join(EXECUTABLE))
            .no_sandbox()
            .user_data_dir(profile.path())
            .window_size(1280, 800)
            .launch_timeout(PAGE_TIMEOUT);
        if cfg!(target_os = "linux") {
            config = config
                .env("LD_LIBRARY_PATH", folder.join("lib").to_string_lossy())
                .env(
                    "FONTCONFIG_FILE",
                    folder.join("fonts.conf").to_string_lossy(),
                );
        }
        let (mut browser, mut handler) =
            Browser::launch(config.build().map_err(|error| anyhow!(error))?)
                .await
                .context("the browser did not start")?;
        let events = tokio::spawn(async move { while handler.next().await.is_some() {} });
        let result = prove(&browser, &self.pages).await;
        let _ = browser.close().await;
        let _ = browser.wait().await;
        events.abort();
        result
    }
}

async fn fetch(from: &str, to: &Path) -> Result<()> {
    let mut out = tokio::fs::File::create(to).await?;
    if from.starts_with("https://") || from.starts_with("http://") {
        let mut response = reqwest::get(from).await?.error_for_status()?;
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
    let step = frame.color_type.samples();
    let pixels = &pixels[..frame.buffer_size()];
    let first = &pixels[..step];
    Ok(pixels.chunks_exact(step).all(|pixel| pixel == first))
}

#[cfg(test)]
mod tests {
    use super::*;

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
