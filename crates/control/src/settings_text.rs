use crate::protocol::{NetworkRecordView, NetworkSettingsInput};

fn escape_single_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            other => out.push(other),
        }
    }
    out
}

fn unescape_single_line(text: &str) -> Result<String, String> {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('\\') => out.push('\\'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some(other) => {
                    return Err(format!("unsupported escape sequence \\{other}"));
                }
                None => return Err("trailing backslash in value".to_owned()),
            }
        } else {
            out.push(ch);
        }
    }
    Ok(out)
}

pub fn settings_diff(current: &NetworkRecordView, updated: &NetworkSettingsInput) -> Vec<String> {
    let mut changes = Vec::new();
    if current.name != updated.name {
        changes.push(format!("name: {} -> {}", current.name, updated.name));
    }
    if current.rules != updated.rules {
        changes.push(format!(
            "rules: {} -> {}",
            escape_single_line(&current.rules),
            escape_single_line(&updated.rules)
        ));
    }
    if current.honour_robots_txt != updated.honour_robots_txt {
        changes.push(format!(
            "honour_robots_txt: {} -> {}",
            current.honour_robots_txt, updated.honour_robots_txt
        ));
    }
    if current.browser_rendering != updated.browser_rendering {
        changes.push(format!(
            "browser_rendering: {} -> {}",
            current.browser_rendering, updated.browser_rendering
        ));
    }
    if current.per_peer_requests_per_sec != updated.per_peer_requests_per_sec {
        changes.push(format!(
            "per_peer_requests_per_sec: {} -> {}",
            current.per_peer_requests_per_sec, updated.per_peer_requests_per_sec
        ));
    }
    if current.per_network_requests_per_sec != updated.per_network_requests_per_sec {
        changes.push(format!(
            "per_network_requests_per_sec: {} -> {}",
            current.per_network_requests_per_sec, updated.per_network_requests_per_sec
        ));
    }
    if current.max_crawl_pages != updated.max_crawl_pages {
        changes.push(format!(
            "max_crawl_pages: {} -> {}",
            current.max_crawl_pages, updated.max_crawl_pages
        ));
    }
    if current.max_document_bytes != updated.max_document_bytes {
        changes.push(format!(
            "max_document_bytes: {} -> {}",
            current.max_document_bytes, updated.max_document_bytes
        ));
    }
    if current.max_parse_memory_bytes != updated.max_parse_memory_bytes {
        changes.push(format!(
            "max_parse_memory_bytes: {} -> {}",
            current.max_parse_memory_bytes, updated.max_parse_memory_bytes
        ));
    }
    if current.max_parse_time_secs != updated.max_parse_time_secs {
        changes.push(format!(
            "max_parse_time_secs: {} -> {}",
            current.max_parse_time_secs, updated.max_parse_time_secs
        ));
    }
    if current.copies != updated.copies {
        changes.push(format!("copies: {} -> {}", current.copies, updated.copies));
    }
    changes
}

pub fn format_editable_settings(record: &NetworkRecordView) -> String {
    [
        format!("name = {}", record.name),
        format!("rules = {}", escape_single_line(&record.rules)),
        format!("honour_robots_txt = {}", record.honour_robots_txt),
        format!("browser_rendering = {}", record.browser_rendering),
        format!(
            "per_peer_requests_per_sec = {}",
            record.per_peer_requests_per_sec
        ),
        format!(
            "per_network_requests_per_sec = {}",
            record.per_network_requests_per_sec
        ),
        format!("max_crawl_pages = {}", record.max_crawl_pages),
        format!("max_document_bytes = {}", record.max_document_bytes),
        format!("max_parse_memory_bytes = {}", record.max_parse_memory_bytes),
        format!("max_parse_time_secs = {}", record.max_parse_time_secs),
        format!("copies = {}", record.copies),
    ]
    .join("\n")
        + "\n"
}

fn parse_bool(key: &str, value: &str) -> Result<bool, String> {
    match value {
        "true" => Ok(true),
        "false" => Ok(false),
        other => Err(format!("invalid boolean for {key}: {other}")),
    }
}

pub fn parse_settings_overrides(
    current: &NetworkRecordView,
    text: &str,
) -> Result<NetworkSettingsInput, String> {
    let mut settings = NetworkSettingsInput {
        name: current.name.clone(),
        rules: current.rules.clone(),
        honour_robots_txt: current.honour_robots_txt,
        browser_rendering: current.browser_rendering,
        per_peer_requests_per_sec: current.per_peer_requests_per_sec,
        per_network_requests_per_sec: current.per_network_requests_per_sec,
        max_crawl_pages: current.max_crawl_pages,
        max_document_bytes: current.max_document_bytes,
        max_parse_memory_bytes: current.max_parse_memory_bytes,
        max_parse_time_secs: current.max_parse_time_secs,
        copies: current.copies,
    };
    for (idx, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err(format!("line {}: expected `key = value`", idx + 1));
        };
        let key = key.trim();
        let value = value.trim();
        match key {
            "name" => settings.name = value.to_owned(),
            "rules" => settings.rules = unescape_single_line(value)?,
            "honour_robots_txt" => settings.honour_robots_txt = parse_bool(key, value)?,
            "browser_rendering" => settings.browser_rendering = parse_bool(key, value)?,
            "per_peer_requests_per_sec" => {
                settings.per_peer_requests_per_sec =
                    value.parse().map_err(|e| format!("invalid {key}: {e}"))?;
            }
            "per_network_requests_per_sec" => {
                settings.per_network_requests_per_sec =
                    value.parse().map_err(|e| format!("invalid {key}: {e}"))?;
            }
            "max_crawl_pages" => {
                settings.max_crawl_pages =
                    value.parse().map_err(|e| format!("invalid {key}: {e}"))?;
            }
            "max_document_bytes" => {
                settings.max_document_bytes =
                    value.parse().map_err(|e| format!("invalid {key}: {e}"))?;
            }
            "max_parse_memory_bytes" => {
                settings.max_parse_memory_bytes =
                    value.parse().map_err(|e| format!("invalid {key}: {e}"))?;
            }
            "max_parse_time_secs" => {
                settings.max_parse_time_secs =
                    value.parse().map_err(|e| format!("invalid {key}: {e}"))?;
            }
            "copies" => {
                settings.copies = value.parse().map_err(|e| format!("invalid {key}: {e}"))?;
            }
            other => return Err(format!("unknown network setting {other:?}")),
        }
    }
    Ok(settings)
}
