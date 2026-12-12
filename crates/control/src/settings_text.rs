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
    if current.shift_secs != updated.shift_secs {
        changes.push(format!(
            "shift_secs: {} -> {}",
            current.shift_secs, updated.shift_secs
        ));
    }
    if current.watchers != updated.watchers {
        changes.push(format!(
            "watchers: {} -> {}",
            current.watchers, updated.watchers
        ));
    }
    if current.reliable_one_in != updated.reliable_one_in {
        changes.push(format!(
            "reliable_one_in: {} -> {}",
            current.reliable_one_in, updated.reliable_one_in
        ));
    }
    if current.long_period_secs != updated.long_period_secs {
        changes.push(format!(
            "long_period_secs: {} -> {}",
            current.long_period_secs, updated.long_period_secs
        ));
    }
    if current.short_period_secs != updated.short_period_secs {
        changes.push(format!(
            "short_period_secs: {} -> {}",
            current.short_period_secs, updated.short_period_secs
        ));
    }
    if current.bandwidth_cap != updated.bandwidth_cap {
        changes.push(format!(
            "bandwidth_cap: {} -> {}",
            current.bandwidth_cap, updated.bandwidth_cap
        ));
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
        format!("shift_secs = {}", record.shift_secs),
        format!("watchers = {}", record.watchers),
        format!("reliable_one_in = {}", record.reliable_one_in),
        format!("long_period_secs = {}", record.long_period_secs),
        format!("short_period_secs = {}", record.short_period_secs),
        format!("bandwidth_cap = {}", record.bandwidth_cap),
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
        shift_secs: current.shift_secs,
        watchers: current.watchers,
        reliable_one_in: current.reliable_one_in,
        long_period_secs: current.long_period_secs,
        short_period_secs: current.short_period_secs,
        bandwidth_cap: current.bandwidth_cap,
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
            "shift_secs" => {
                settings.shift_secs = value.parse().map_err(|e| format!("invalid {key}: {e}"))?;
            }
            "watchers" => {
                settings.watchers = value.parse().map_err(|e| format!("invalid {key}: {e}"))?;
            }
            "reliable_one_in" => {
                settings.reliable_one_in =
                    value.parse().map_err(|e| format!("invalid {key}: {e}"))?;
            }
            "long_period_secs" => {
                settings.long_period_secs =
                    value.parse().map_err(|e| format!("invalid {key}: {e}"))?;
            }
            "short_period_secs" => {
                settings.short_period_secs =
                    value.parse().map_err(|e| format!("invalid {key}: {e}"))?;
            }
            "bandwidth_cap" => {
                settings.bandwidth_cap =
                    value.parse().map_err(|e| format!("invalid {key}: {e}"))?;
            }

            other => return Err(format!("unknown network setting {other:?}")),
        }
    }
    Ok(settings)
}
