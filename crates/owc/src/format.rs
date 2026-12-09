use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use owc_control::{CaptureEvent, CrawlArgs, CrawlReport, QueryAnswer};
use owc_crawl::{CEILING, CrawlRequest, Pattern, split_scheme};
use owc_fetcher::Capture;
use url::Url;

pub const MAIN_NETWORK: &str = "owc-main";
pub const SELECTED_NETWORK_FILE: &str = "selected-network";
pub const NETWORKS_DIR: &str = "networks";
pub const MAX_NETWORK_NAME_LEN: usize = 63;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

pub fn data_dir(
    given: Option<PathBuf>,
    xdg: Option<String>,
    home: Option<String>,
) -> Result<PathBuf, String> {
    given
        .or_else(|| {
            xdg.filter(|xdg| !xdg.is_empty())
                .map(|xdg| PathBuf::from(xdg).join("owc"))
        })
        .or_else(|| home.map(|home| PathBuf::from(home).join(".local/share/owc")))
        .ok_or_else(|| "no --data given, and neither XDG_DATA_HOME nor HOME is set".to_owned())
}

pub fn resolve_data_dir(given: Option<PathBuf>) -> Result<PathBuf, String> {
    data_dir(
        given,
        std::env::var("XDG_DATA_HOME").ok(),
        std::env::var("HOME").ok(),
    )
}

pub fn check_legacy_layout(data: &Path) -> Result<(), String> {
    if data.join(NETWORKS_DIR).exists() {
        return Ok(());
    }
    let has_legacy = ["peer.key", "parts", "crawls"]
        .into_iter()
        .any(|entry| data.join(entry).exists());
    if has_legacy {
        let target = network_dir(data, MAIN_NETWORK);
        return Err(format!(
            "{} holds a store from the older single-folder layout; move its files into {} first (for example: mkdir -p {} && mv {}/{{peer.key,parts,crawls,lock}} {}/)",
            data.display(),
            target.display(),
            target.display(),
            data.display(),
            target.display()
        ));
    }
    Ok(())
}

pub fn validate_network_name(name: &str) -> Result<&str, String> {
    if name.is_empty() || name.len() > MAX_NETWORK_NAME_LEN {
        return Err(format!(
            "network name {name:?} must be 1 to {MAX_NETWORK_NAME_LEN} lowercase letters, digits or hyphens"
        ));
    }
    let bytes = name.as_bytes();
    let starts_ok = bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit();
    let rest_ok = bytes
        .iter()
        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-');
    if !starts_ok || !rest_ok {
        return Err(format!(
            "network name {name:?} must start with a lowercase letter or digit and use only lowercase letters, digits and hyphens"
        ));
    }
    Ok(name)
}

pub fn selected_network(data: &Path) -> Result<String, String> {
    let path = data.join(SELECTED_NETWORK_FILE);
    match fs::read_to_string(&path) {
        Ok(text) => {
            let name = text.trim();
            validate_network_name(name)?;
            Ok(name.to_owned())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(MAIN_NETWORK.to_owned()),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

pub fn set_selected_network(data: &Path, name: &str) -> Result<(), String> {
    validate_network_name(name)?;
    let peer_dir = network_dir(data, name);
    if !peer_dir.is_dir() {
        return Err(format!(
            "no network named {name:?} in {}; start it first with `owc -n {name} peer start`",
            data.display()
        ));
    }
    let target = data.join(SELECTED_NETWORK_FILE);
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let unfinished = data.join(format!(
        "{SELECTED_NETWORK_FILE}.{}.{seq}.tmp",
        std::process::id()
    ));
    let write_result = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&unfinished)?;
        file.write_all(format!("{name}\n").as_bytes())?;
        file.sync_all()?;
        fs::rename(&unfinished, &target)
    })();
    if let Err(error) = write_result {
        let _ = fs::remove_file(&unfinished);
        return Err(format!("{}: {error}", target.display()));
    }
    Ok(())
}

pub fn resolve_network(data: &Path, given: Option<&str>) -> Result<String, String> {
    match given {
        Some(name) => {
            validate_network_name(name)?;
            Ok(name.to_owned())
        }
        None => selected_network(data),
    }
}

pub fn network_dir(data: &Path, network: &str) -> PathBuf {
    data.join(NETWORKS_DIR).join(network)
}

pub fn list_networks(data: &Path) -> Result<Vec<String>, String> {
    let root = data.join(NETWORKS_DIR);
    let entries = match fs::read_dir(&root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("{}: {error}", root.display())),
    };
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| format!("{}: {error}", root.display()))?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        if let Some(name) = entry.file_name().to_str()
            && validate_network_name(name).is_ok()
        {
            names.push(name.to_owned());
        }
    }
    names.sort();
    Ok(names)
}

pub fn start_command_hint(data_flag: Option<&Path>, network_flag: Option<&str>) -> String {
    let mut parts = vec!["owc".to_owned()];
    if let Some(data) = data_flag {
        parts.push("--data".to_owned());
        parts.push(data.display().to_string());
    }
    if let Some(network) = network_flag {
        parts.push("-n".to_owned());
        parts.push(network.to_owned());
    }
    parts.push("peer".to_owned());
    parts.push("start".to_owned());
    parts.join(" ")
}

pub fn limit(given: Option<u64>) -> Result<u64, String> {
    match given {
        None => Ok(CEILING),
        Some(0) => Err("--limit must be at least 1".to_owned()),
        Some(limit) if limit > CEILING => Err(format!("--limit can be at most {CEILING}")),
        Some(limit) => Ok(limit),
    }
}

pub fn start(from: &str, pattern: &Pattern) -> Result<Url, String> {
    let written = if split_scheme(from).is_some() {
        from.to_owned()
    } else {
        format!("{}://{from}", pattern.start().scheme())
    };
    let address = Url::parse(&written).map_err(|error| format!("--from {from}: {error}"))?;
    if !matches!(address.scheme(), "http" | "https") {
        return Err(format!("--from {from}: only http and https can be crawled"));
    }
    Ok(address)
}

pub fn parse_crawl_request(args: &CrawlArgs) -> Result<CrawlRequest, String> {
    let pattern = Pattern::parse(&args.pattern).map_err(|error| error.to_string())?;
    let from = args
        .from
        .as_deref()
        .map(|from| start(from, &pattern))
        .transpose()?;
    let limit = limit(args.limit)?;
    Ok(CrawlRequest {
        pattern,
        from,
        limit,
    })
}

pub fn utc(time: SystemTime) -> String {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    utc_millis(since.as_millis() as u64)
}

pub fn utc_millis(millis: u64) -> String {
    let seconds = millis / 1_000;
    let subsec_millis = millis % 1_000;
    let days = (seconds / 86_400) as i64;
    let era = (days + 719_468).div_euclid(146_097);
    let day_of_era = (days + 719_468) - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        seconds / 3_600 % 24,
        seconds / 60 % 60,
        seconds % 60,
        subsec_millis
    )
}

pub fn capture_event(capture: &Capture) -> CaptureEvent {
    let observed_at_millis = capture
        .observed_at
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_millis() as u64;
    CaptureEvent {
        observed_at_millis,
        http_status: capture.http_status,
        error: capture.error.map(|error| error.as_str().to_owned()),
        url: capture.url.to_string(),
    }
}

pub fn log_line(event: &CaptureEvent) -> String {
    let outcome = match (event.http_status, event.error.as_deref()) {
        (Some(status), Some(error)) => format!("{status} {error}"),
        (Some(status), None) => status.to_string(),
        (None, Some(error)) => error.to_owned(),
        (None, None) => "-".to_owned(),
    };
    format!(
        "{} {outcome} {}",
        utc_millis(event.observed_at_millis),
        event.url
    )
}

pub fn crawl_summary(report: &CrawlReport) -> String {
    let how = if report.capped { "capped" } else { "finished" };
    let carried = if report.carried_on {
        ", carried on from an earlier run"
    } else {
        ""
    };
    let pages = if report.captured == 1 {
        "page"
    } else {
        "pages"
    };
    format!(
        "crawl {}: {how}, {} {pages} captured{carried}",
        report.crawl, report.captured
    )
}

pub fn answer_table(answer: &QueryAnswer, took: Duration) -> String {
    let cell = |value: &Option<String>| value.clone().unwrap_or_else(|| "NULL".to_owned());
    let mut widths: Vec<usize> = answer
        .columns
        .iter()
        .map(|name| name.chars().count())
        .collect();
    for row in &answer.rows {
        for (width, value) in widths.iter_mut().zip(row) {
            *width = (*width).max(cell(value).chars().count());
        }
    }
    let line = |cells: Vec<String>| {
        cells
            .iter()
            .zip(&widths)
            .map(|(text, width)| format!("{text:<width$}"))
            .collect::<Vec<_>>()
            .join("  ")
            .trim_end()
            .to_owned()
    };
    let mut lines = vec![line(answer.columns.clone())];
    lines.extend(
        answer
            .rows
            .iter()
            .map(|row| line(row.iter().map(cell).collect())),
    );
    let count = answer.rows.len();
    let noun = if count == 1 { "row" } else { "rows" };
    lines.push(format!("({count} {noun}, {:.1} s)", took.as_secs_f64()));
    lines.join("\n")
}

pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        text.push(DIGITS[(byte >> 4) as usize] as char);
        text.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    text
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::thread;

    use super::*;

    #[test]
    fn the_data_folder_follows_the_flag_then_xdg_then_home() {
        let some = |text: &str| Some(text.to_owned());
        assert_eq!(
            data_dir(Some("/given".into()), some("/x"), some("/h")),
            Ok("/given".into())
        );
        assert_eq!(data_dir(None, some("/x"), some("/h")), Ok("/x/owc".into()));
        assert_eq!(
            data_dir(None, some(""), some("/h")),
            Ok("/h/.local/share/owc".into())
        );
        assert!(data_dir(None, None, None).is_err());
    }

    #[test]
    fn network_names_reject_traversal_and_selection_requires_existing_network() {
        assert!(validate_network_name("owc-main").is_ok());
        assert!(validate_network_name("work-2").is_ok());
        for bad in ["", "-lead", "Upper", "../escape", "a/b", "with space"] {
            assert!(validate_network_name(bad).is_err(), "{bad:?} should fail");
        }
        let too_long = "a".repeat(MAX_NETWORK_NAME_LEN + 1);
        assert!(validate_network_name(&too_long).is_err());

        let dir = tempfile::tempdir().unwrap();
        assert_eq!(resolve_network(dir.path(), None).unwrap(), MAIN_NETWORK);
        assert_eq!(resolve_network(dir.path(), Some("lab")).unwrap(), "lab");
        assert!(set_selected_network(dir.path(), "typo").is_err());

        fs::create_dir_all(network_dir(dir.path(), "work")).unwrap();
        set_selected_network(dir.path(), "work").unwrap();
        assert_eq!(resolve_network(dir.path(), None).unwrap(), "work");
        assert_eq!(
            resolve_network(dir.path(), Some("owc-main")).unwrap(),
            "owc-main"
        );
    }

    #[test]
    fn concurrent_selected_network_updates_never_collide() {
        let dir = Arc::new(tempfile::tempdir().unwrap());
        fs::create_dir_all(network_dir(dir.path(), "alpha")).unwrap();
        fs::create_dir_all(network_dir(dir.path(), "beta")).unwrap();

        let mut handles = Vec::new();
        for worker in 0..8 {
            let dir = Arc::clone(&dir);
            let name = if worker % 2 == 0 { "alpha" } else { "beta" };
            handles.push(thread::spawn(move || {
                for _ in 0..25 {
                    set_selected_network(dir.path(), name).unwrap();
                }
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        let final_name = selected_network(dir.path()).unwrap();
        assert!(matches!(final_name.as_str(), "alpha" | "beta"));
    }

    #[test]
    fn legacy_flat_store_is_detected_instead_of_silently_bypassed() {
        let dir = tempfile::tempdir().unwrap();
        assert!(check_legacy_layout(dir.path()).is_ok());
        fs::write(dir.path().join("peer.key"), [0u8; 32]).unwrap();
        let error = check_legacy_layout(dir.path()).unwrap_err();
        assert!(error.contains("networks/owc-main"));
    }

    #[test]
    fn a_limit_must_be_between_one_and_the_ceiling() {
        assert_eq!(limit(None), Ok(CEILING));
        assert_eq!(limit(Some(5)), Ok(5));
        assert_eq!(limit(Some(CEILING)), Ok(CEILING));
        assert!(limit(Some(0)).is_err());
        assert!(limit(Some(CEILING + 1)).is_err());
    }

    #[test]
    fn a_start_without_a_scheme_takes_the_patterns() {
        let pattern = Pattern::parse("http://example.com/docs/*").unwrap();
        assert_eq!(
            start("example.com/", &pattern).unwrap().as_str(),
            "http://example.com/"
        );
        assert_eq!(
            start("https://example.com/x", &pattern).unwrap().as_str(),
            "https://example.com/x"
        );
        assert_eq!(
            start("example.com/a?next=https://other", &pattern)
                .unwrap()
                .as_str(),
            "http://example.com/a?next=https://other"
        );
        assert!(start("ftp://example.com/", &pattern).is_err());
    }

    #[test]
    fn request_times_are_written_in_utc_to_the_millisecond() {
        for (since, written) in [
            (0, "1970-01-01T00:00:00.000Z"),
            (951_782_400_250, "2000-02-29T00:00:00.250Z"),
            (1_796_609_108_123, "2026-12-07T02:05:08.123Z"),
        ] {
            assert_eq!(utc(UNIX_EPOCH + Duration::from_millis(since)), written);
        }
    }
}
