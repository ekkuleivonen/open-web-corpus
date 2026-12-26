use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use owc_control::{
    CaptureEvent, ClientError, CrawlArgs, CrawlReport, DoctorReport, QueryAnswer, Value,
};
use owc_crawl::work::CaptureReport;
use owc_crawl::{CEILING, CrawlRequest, Pattern, split_scheme};
use url::Url;

pub fn start_command_hint(data_flag: Option<&Path>) -> String {
    let mut parts = vec!["owc".to_owned()];
    if let Some(data) = data_flag {
        parts.push("--data".to_owned());
        parts.push(data.display().to_string());
    }
    parts.push("peer".to_owned());
    parts.push("start".to_owned());
    parts.join(" ")
}

pub fn format_client_error(error: ClientError, data_flag: Option<&Path>) -> String {
    match error {
        ClientError::NotRunning(path) => {
            let hint = start_command_hint(data_flag);
            format!(
                "peer is not running ({}); start it with `{hint}`",
                path.display()
            )
        }
        other => other.to_string(),
    }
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

pub const MOST_PATTERNS: usize = 10_000;

pub fn crawl_requests(args: Option<Vec<CrawlArgs>>) -> Result<Vec<(String, CrawlRequest)>, String> {
    let args = args.ok_or_else(|| "missing crawl arguments".to_owned())?;
    if args.is_empty() {
        return Err("no patterns to crawl".to_owned());
    }
    if args.len() > MOST_PATTERNS {
        return Err(format!(
            "{} patterns, more than the {MOST_PATTERNS} one request may hold",
            args.len()
        ));
    }
    args.into_iter()
        .map(|args| parse_crawl_request(&args).map(|request| (args.pattern, request)))
        .collect()
}

pub fn crawl_file(text: &str) -> Result<Vec<CrawlArgs>, String> {
    let mut crawls = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut words = trimmed.split_whitespace();
        let Some(pattern) = words.next() else {
            continue;
        };
        let mut args = CrawlArgs {
            pattern: pattern.to_owned(),
            from: None,
            limit: None,
        };
        let said = |error: String| format!("line {}: {error}", index + 1);
        while let Some(option) = words.next() {
            let value = words
                .next()
                .ok_or_else(|| said(format!("{option} needs a value")))?;
            match option {
                "--limit" => {
                    let limit = value
                        .parse()
                        .map_err(|_| said(format!("--limit {value} is not a number")))?;
                    args.limit = Some(limit);
                }
                "--from" => args.from = Some(value.to_owned()),
                other => return Err(said(format!("{other} is not --limit or --from"))),
            }
        }
        parse_crawl_request(&args).map_err(said)?;
        crawls.push(args);
    }
    crawl_requests(Some(crawls.clone()))?;
    Ok(crawls)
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

pub fn capture_event(capture: &CaptureReport) -> CaptureEvent {
    CaptureEvent {
        observed_at_millis: capture.observed_at_millis,
        http_status: capture.status,
        flag: capture.flag.clone(),
        url: capture.address.to_string(),
    }
}

pub fn log_line(event: &CaptureEvent) -> String {
    let outcome = match (event.http_status, event.flag.as_deref()) {
        (Some(status), Some(flag)) => format!("{status} {flag}"),
        (Some(status), None) => status.to_string(),
        (None, Some(flag)) => flag.to_owned(),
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
    let missed = match report.not_shown {
        0 => String::new(),
        n => format!("; {} not shown", counted(n, "capture", "captures")),
    };
    format!(
        "crawl for {}: {how}, {}{}{missed}",
        report.pattern,
        collected(report.captured, report.redirects, report.flagged),
        ended_elsewhere(report.moved.as_deref(), report.lost)
    )
}

pub fn collected(captured: u64, redirects: u64, flagged: u64) -> String {
    let pages = captured.saturating_sub(redirects).saturating_sub(flagged);
    let mut text = match pages {
        0 => "no page captured".to_owned(),
        n => format!("{} captured", counted(n, "page", "pages")),
    };
    if redirects > 0 {
        text.push_str(&format!(
            " after {}",
            counted(redirects, "redirect", "redirects")
        ));
    }
    if flagged > 0 {
        text.push_str(&format!(", {flagged} flagged"));
    }
    text
}

pub fn ended_elsewhere(moved: Option<&str>, lost: bool) -> String {
    match moved {
        Some(url) => {
            format!(
                "; the starting page has moved to {url}, outside the pattern; start a crawl there for more"
            )
        }
        None if lost => "; the redirects from the starting page do not lead to a page".to_owned(),
        None => String::new(),
    }
}

fn counted(count: u64, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

pub fn chunks_line(chunks: owc_control::ChunkHealth) -> String {
    let owc_control::ChunkHealth {
        found,
        repaired,
        unavailable,
    } = chunks;
    let noun = if found == 1 { "chunk" } else { "chunks" };
    let mut line = format!("{found} damaged {noun} found, {repaired} repaired");
    if unavailable > 0 {
        line += &format!(", {unavailable} without a good copy at another archiver");
    }
    line
}

pub fn doctor_report(report: &DoctorReport) -> String {
    let mut lines = vec![
        format!("peer {}", report.peer_id),
        format!(
            "verified {} and their bodies",
            counted(report.captures, "signed capture", "signed captures")
        ),
        format!(
            "checked local SQL inputs for {}",
            counted(report.sql_segments, "segment", "segments")
        ),
        format!(
            "checked {}",
            counted(report.sealed.len() as u64, "sealed file", "sealed files")
        ),
    ];
    for file in &report.sealed {
        let state = if file.intact { "intact" } else { "damaged" };
        lines.push(format!(
            "  {} {} {} bytes {state}",
            file.kind, file.hash, file.bytes
        ));
    }
    if report.chunks.found > 0 {
        lines.push(chunks_line(report.chunks));
    }
    if report.healthy() {
        lines.push("healthy".into());
    } else {
        lines.push(counted(
            report.problems.len() as u64,
            "problem:",
            "problems:",
        ));
        for problem in &report.problems {
            lines.push(format!("  {}: {}", problem.what, problem.detail));
            lines.push(format!("    next: {}", problem.next));
        }
    }
    lines.join("\n")
}

pub fn answer_table(
    answer: &QueryAnswer,
    took: Duration,
    status: owc_control::QueryStatus,
) -> String {
    let cell = |value: &Value| match value {
        Value::Null => "NULL".to_owned(),
        Value::Integer(number) => number.to_string(),
        Value::Float(number) => number.to_string(),
        Value::Boolean(truth) => truth.to_string(),
        Value::Text(text) => text.clone(),
    };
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
        let last = cells.len().saturating_sub(1);
        cells
            .iter()
            .zip(&widths)
            .enumerate()
            .map(|(index, (text, &width))| {
                if index == last {
                    return text.clone();
                }
                let missing = width.saturating_sub(text.chars().count());
                let mut padded = String::with_capacity(text.len() + missing);
                padded.push_str(text);
                padded.extend(std::iter::repeat_n(' ', missing));
                padded
            })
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
    lines.push(format!(
        "({count} {noun}, {:.1} s, {status})",
        took.as_secs_f64()
    ));
    lines.join("\n")
}

fn value_json(value: &Value) -> serde_json::Value {
    match value {
        Value::Null => serde_json::Value::Null,
        Value::Integer(number) => serde_json::Value::from(*number),
        Value::Float(number) => serde_json::Number::from_f64(*number)
            .map(serde_json::Value::Number)
            .unwrap_or(serde_json::Value::Null),
        Value::Boolean(truth) => serde_json::Value::Bool(*truth),
        Value::Text(text) => serde_json::Value::String(text.clone()),
    }
}

fn status_json(status: &owc_control::QueryStatus) -> serde_json::Value {
    match status {
        owc_control::QueryStatus::Local => serde_json::json!({
            "kind": "local",
            "complete": true,
            "text": status.to_string(),
        }),
        owc_control::QueryStatus::Holders {
            answered,
            expected,
            missing,
            captures,
            holders,
            handing_over,
            unconfirmed_segments,
            different_indexers,
            moving,
            unchecked_versions,
            damaged,
        } => serde_json::json!({
            "kind": "holders",
            "complete": status.is_complete(),
            "handingOver": handing_over,
            "unconfirmedSegments": unconfirmed_segments,
            "differentIndexers": different_indexers,
            "movingData": moving,
            "uncheckedVersions": unchecked_versions,
            "damaged": damaged,
            "answered": answered,
            "expected": expected,
            "missing": missing,
            "capturesReady": captures.ready,
            "capturesArchived": captures.archived,
            "holders": holders,
            "text": status.to_string(),
        }),
    }
}

pub fn answer_json(
    answer: &QueryAnswer,
    took: Duration,
    status: &owc_control::QueryStatus,
) -> String {
    let rows: Vec<serde_json::Value> = answer
        .rows
        .iter()
        .map(|row| {
            let mut obj = serde_json::Map::with_capacity(answer.columns.len());
            for (col, val) in answer.columns.iter().zip(row) {
                obj.insert(col.clone(), value_json(val));
            }
            serde_json::Value::Object(obj)
        })
        .collect();
    serde_json::json!({
        "columns": answer.columns,
        "rows": rows,
        "rowCount": answer.rows.len(),
        "elapsedMs": took.as_millis() as u64,
        "status": status_json(status),
    })
    .to_string()
}

pub fn answer_jsonl(answer: &QueryAnswer) -> String {
    answer
        .rows
        .iter()
        .map(|row| {
            let mut obj = serde_json::Map::with_capacity(answer.columns.len());
            for (col, val) in answer.columns.iter().zip(row) {
                obj.insert(col.clone(), value_json(val));
            }
            serde_json::Value::Object(obj).to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn delimited_cell(value: &Value, delimiter: char) -> String {
    let raw = match value {
        Value::Null => String::new(),
        Value::Integer(number) => number.to_string(),
        Value::Float(number) => number.to_string(),
        Value::Boolean(truth) => truth.to_string(),
        Value::Text(text) => text.clone(),
    };
    if delimiter == ','
        && (raw.contains(',') || raw.contains('"') || raw.contains('\n') || raw.contains('\r'))
    {
        format!("\"{}\"", raw.replace('"', "\"\""))
    } else if delimiter == '\t' {
        raw.replace(['\t', '\n', '\r'], " ")
    } else {
        raw
    }
}

pub fn answer_delimited(answer: &QueryAnswer, delimiter: char) -> String {
    let sep = delimiter.to_string();
    let mut lines = Vec::with_capacity(answer.rows.len() + 1);
    lines.push(
        answer
            .columns
            .iter()
            .map(|col| delimited_cell(&Value::Text(col.clone()), delimiter))
            .collect::<Vec<_>>()
            .join(&sep),
    );
    for row in &answer.rows {
        lines.push(
            row.iter()
                .map(|val| delimited_cell(val, delimiter))
                .collect::<Vec<_>>()
                .join(&sep),
        );
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crawl_says_how_many_pages_it_has_and_why_it_may_have_none() {
        for (counts, text) in [
            ((0, 0, 0), "no page captured"),
            ((1, 0, 0), "1 page captured"),
            ((2, 1, 0), "1 page captured after 1 redirect"),
            ((13, 2, 1), "10 pages captured after 2 redirects, 1 flagged"),
            ((1, 0, 1), "no page captured, 1 flagged"),
        ] {
            assert_eq!(collected(counts.0, counts.1, counts.2), text);
        }
        assert_eq!(ended_elsewhere(None, false), "");
        assert!(ended_elsewhere(None, true).contains("do not lead to a page"));
        assert!(ended_elsewhere(Some("https://new.example/"), false).contains("new.example"));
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
    fn a_crawl_file_reads_each_lines_options_and_names_the_line_it_refuses() {
        let read = crawl_file(
            "example.com/hello/* --limit 100\n\n   \nexample.org/* --from example.org/start --limit 2\nexample.net/\n",
        )
        .unwrap();
        assert_eq!(
            read,
            vec![
                CrawlArgs {
                    pattern: "example.com/hello/*".to_owned(),
                    from: None,
                    limit: Some(100),
                },
                CrawlArgs {
                    pattern: "example.org/*".to_owned(),
                    from: Some("example.org/start".to_owned()),
                    limit: Some(2),
                },
                CrawlArgs {
                    pattern: "example.net/".to_owned(),
                    from: None,
                    limit: None,
                },
            ]
        );
        for (file, line) in [
            ("example.com/*\n\nftp://example.com/*\n", "line 3:"),
            ("example.com/*\nexample.org/* --limit\n", "line 2:"),
            ("example.com/* --limit 0\n", "line 1:"),
            ("example.com/* --depth 3\n", "line 1:"),
            ("example.com/* --name news\n", "line 1:"),
        ] {
            let refusal = crawl_file(file).unwrap_err();
            assert!(refusal.starts_with(line), "{file:?}: {refusal}");
        }
        assert!(
            crawl_file("example.com/* --name news\n")
                .unwrap_err()
                .contains("--limit or --from")
        );
        assert!(crawl_file("\n\n").is_err());
        assert!(crawl_file(&"example.com/*\n".repeat(MOST_PATTERNS)).is_ok());
        assert!(crawl_file(&"example.com/*\n".repeat(MOST_PATTERNS + 1)).is_err());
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
