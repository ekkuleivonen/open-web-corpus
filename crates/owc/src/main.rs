use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use clap::{Parser, Subcommand};
use owc_crawl::{CEILING, CrawlRequest, Ending, Pattern, crawl};
use owc_fetcher::{Capture, Fetcher};
use owc_store::Store;
use url::Url;

/// Open Web Corpus: the public web, kept as tables.
#[derive(Parser)]
#[command(name = "owc", version)]
struct Owc {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Crawl an address pattern on this peer and store what comes back.
    Crawl {
        /// The address pattern, such as '*.example.com/*' or 'http://example.com/docs/*'.
        pattern: String,
        /// The page to start from, instead of the pattern's own start.
        #[arg(long)]
        from: Option<String>,
        /// The most pages to capture, up to 1,000,000.
        #[arg(long)]
        limit: Option<u64>,
        /// Where the store is kept. Defaults to $XDG_DATA_HOME/owc, or ~/.local/share/owc.
        #[arg(long)]
        data: Option<PathBuf>,
    },
}

fn data_dir(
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

fn limit(given: Option<u64>) -> Result<u64, String> {
    match given {
        None => Ok(CEILING),
        Some(0) => Err("--limit must be at least 1".to_owned()),
        Some(limit) if limit > CEILING => Err(format!("--limit can be at most {CEILING}")),
        Some(limit) => Ok(limit),
    }
}

fn start(from: &str, pattern: &Pattern) -> Result<Url, String> {
    let has_scheme = from
        .split(['/', '?', '#'])
        .next()
        .is_some_and(|first| first.ends_with(':'));
    let written = if has_scheme {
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

fn utc(time: SystemTime) -> String {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let seconds = since.as_secs();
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
        since.subsec_millis()
    )
}

fn log_line(capture: &Capture) -> String {
    let outcome = match (capture.http_status, capture.error) {
        (Some(status), Some(error)) => format!("{status} {}", error.as_str()),
        (Some(status), None) => status.to_string(),
        (None, Some(error)) => error.as_str().to_owned(),
        (None, None) => "-".to_owned(),
    };
    format!("{} {outcome} {}", utc(capture.observed_at), capture.url)
}

async fn run_crawl(
    pattern: String,
    from: Option<String>,
    limit: Option<u64>,
    data: Option<PathBuf>,
) -> Result<String, String> {
    let pattern = Pattern::parse(&pattern).map_err(|error| error.to_string())?;
    let from = from.map(|from| start(&from, &pattern)).transpose()?;
    let limit = self::limit(limit)?;
    let data = data_dir(
        data,
        std::env::var("XDG_DATA_HOME").ok(),
        std::env::var("HOME").ok(),
    )?;
    let mut store = Store::open(&data).map_err(|error| format!("{}: {error}", data.display()))?;
    let request = CrawlRequest {
        pattern,
        from,
        limit,
    };
    let fetcher = Fetcher::new();
    let report = crawl(&fetcher, &mut store, &data, &request, |capture| {
        eprintln!("{}", log_line(capture))
    })
    .await
    .map_err(|error| error.to_string())?;
    let how = match report.ending {
        Ending::Finished => "finished",
        Ending::Capped => "capped",
    };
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
    Ok(format!(
        "crawl {}: {how}, {} {pages} captured{carried}",
        report.crawl, report.captured
    ))
}

#[tokio::main]
async fn main() -> ExitCode {
    let Command::Crawl {
        pattern,
        from,
        limit,
        data,
    } = Owc::parse().command;
    match run_crawl(pattern, from, limit, data).await {
        Ok(summary) => {
            println!("{summary}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("owc: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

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
