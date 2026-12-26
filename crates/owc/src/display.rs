use std::fmt;
use std::io::{self, IsTerminal, Write};

use anstyle::{AnsiColor, Style};
use owc_control::Contribution;

const BYTE_UNITS: [&str; 7] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];
pub const SHORT_ID_LEN: usize = 12;
pub const MAX_PROSE_WIDTH: usize = 84;
pub const DEFAULT_PROSE_WIDTH: usize = 80;

#[derive(Clone, Copy, Debug)]
pub struct Theme {
    color: bool,
}

impl Theme {
    pub fn new(color: bool) -> Self {
        Self { color }
    }

    pub fn plain() -> Self {
        Self { color: false }
    }

    pub fn styled() -> Self {
        Self { color: true }
    }

    pub fn for_stdout() -> Self {
        Self::new(should_color(io::stdout().is_terminal()))
    }

    pub fn for_stderr() -> Self {
        Self::new(should_color(io::stderr().is_terminal()))
    }

    pub fn is_colored(&self) -> bool {
        self.color
    }

    pub fn paint(&self, style: Style, text: impl fmt::Display) -> String {
        if self.color {
            format!("{style}{text}{style:#}")
        } else {
            text.to_string()
        }
    }

    pub fn heading(&self, text: impl fmt::Display) -> String {
        self.paint(Style::new().bold(), text)
    }

    pub fn muted(&self, text: impl fmt::Display) -> String {
        self.paint(Style::new().dimmed(), text)
    }

    pub fn ok(&self, text: impl fmt::Display) -> String {
        self.paint(AnsiColor::Green.on_default(), text)
    }

    pub fn warn(&self, text: impl fmt::Display) -> String {
        self.paint(AnsiColor::Yellow.on_default(), text)
    }

    pub fn err(&self, text: impl fmt::Display) -> String {
        self.paint(AnsiColor::Red.on_default().bold(), text)
    }

    pub fn accent(&self, text: impl fmt::Display) -> String {
        self.paint(AnsiColor::Cyan.on_default(), text)
    }
}

pub fn should_color(is_tty: bool) -> bool {
    if !is_tty {
        return false;
    }
    if std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()) {
        return false;
    }
    if std::env::var_os("TERM").is_some_and(|v| v == "dumb") {
        return false;
    }
    true
}

pub fn write_stdout(text: &str) {
    let mut out = anstream::stdout().lock();
    let _ = writeln!(out, "{text}");
    let _ = out.flush();
}

pub fn write_stderr(text: &str) {
    let mut err = anstream::stderr().lock();
    let _ = writeln!(err, "{text}");
    let _ = err.flush();
}

pub fn prose_width(terminal_width: Option<usize>) -> usize {
    match terminal_width {
        Some(0) | None => DEFAULT_PROSE_WIDTH,
        Some(width) => width.clamp(20, MAX_PROSE_WIDTH),
    }
}

pub fn terminal_prose_width(is_tty: bool) -> usize {
    if !is_tty {
        return DEFAULT_PROSE_WIDTH;
    }
    let width = textwrap::termwidth();
    prose_width(Some(width))
}

pub fn wrap_prose(text: &str, width: usize) -> String {
    let width = prose_width(Some(width));
    let options = textwrap::Options::new(width).break_words(false);
    text.split("\n\n")
        .map(|paragraph| textwrap::fill(paragraph, &options))
        .collect::<Vec<_>>()
        .join("\n\n")
}

pub fn format_u64(n: u64) -> String {
    let mut text = n.to_string();
    for i in (1..text.len()).rev().skip(2).step_by(3) {
        text.insert(i, ',');
    }
    text
}

pub fn short_id(id: &str) -> &str {
    match id.char_indices().nth(SHORT_ID_LEN) {
        Some((idx, _)) => &id[..idx],
        None => id,
    }
}

pub fn display_id(id: &str, full: bool) -> &str {
    if full { id } else { short_id(id) }
}

pub fn format_cpu_millicores(millicores: u64) -> String {
    let value = if millicores >= 10_000 {
        let tenths = (u128::from(millicores) + 50) / 100;
        let whole = (tenths / 10) as u64;
        let frac = tenths % 10;
        if frac == 0 {
            format_u64(whole)
        } else {
            format!("{}.{frac}", format_u64(whole))
        }
    } else {
        let whole = millicores / 1000;
        let rem = millicores % 1000;
        if rem == 0 {
            format_u64(whole)
        } else {
            let frac = format!("{rem:03}");
            let frac = frac.trim_end_matches('0');
            format!("{}.{frac}", format_u64(whole))
        }
    };
    let unit = if millicores == 1000 { "core" } else { "cores" };
    format!("{value} {unit}")
}

pub fn format_cpu(millicores: Option<u64>) -> String {
    millicores.map_or_else(|| "unknown".into(), format_cpu_millicores)
}

pub fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{} B", format_u64(bytes));
    }
    let mut scale = (bytes.ilog2() / 10) as usize;
    if scale >= BYTE_UNITS.len() {
        scale = BYTE_UNITS.len() - 1;
    }
    let mut divisor = 1u128 << (scale * 10);
    let mut tenths = ((bytes as u128) * 10 + divisor / 2) / divisor;
    if tenths >= 10_240 && scale + 1 < BYTE_UNITS.len() {
        scale += 1;
        divisor = 1u128 << (scale * 10);
        tenths = ((bytes as u128) * 10 + divisor / 2) / divisor;
    }
    let whole = tenths / 10;
    let frac = tenths % 10;
    if frac == 0 {
        format!("{} {}", format_u64(whole as u64), BYTE_UNITS[scale])
    } else {
        format!("{}.{frac} {}", format_u64(whole as u64), BYTE_UNITS[scale])
    }
}

pub fn format_bytes_opt(bytes: Option<u64>) -> String {
    bytes.map_or_else(|| "unknown".into(), format_bytes)
}

pub fn format_contribution_inline(contribution: &Contribution) -> String {
    let mut parts = vec![
        format_cpu(contribution.cpu_millicores),
        format!("{} memory", format_bytes_opt(contribution.memory_bytes)),
        format!("{} storage", format_bytes_opt(contribution.disk_bytes)),
    ];
    if let Some(country) = contribution.ip_country.as_deref() {
        parts.push(country.to_owned());
    }
    parts.join(" · ")
}

pub fn format_relative_age(timestamp_secs: u64, now_secs: u64) -> String {
    let diff = now_secs.saturating_sub(timestamp_secs);
    if diff < 5 {
        "just now".into()
    } else if diff < 60 {
        format!("{diff}s ago")
    } else if diff < 3_600 {
        format!("{}m ago", diff / 60)
    } else if diff < 86_400 {
        format!("{}h ago", diff / 3_600)
    } else {
        format!("{}d ago", diff / 86_400)
    }
}

pub fn parse_cpu_cores(input: &str) -> Option<u64> {
    let trimmed = input.trim();
    let number = trimmed
        .strip_suffix("cores")
        .or_else(|| trimmed.strip_suffix("core"))
        .unwrap_or(trimmed)
        .trim();
    parse_scaled_decimal(number, 1_000)
}

pub fn parse_gib_bytes(input: &str) -> Option<u64> {
    let trimmed = input.trim();
    let lower = trimmed.to_ascii_lowercase();
    let (number, unit_bytes): (&str, u128) = if let Some(s) = lower.strip_suffix("tib") {
        (s, 1u128 << 40)
    } else if let Some(s) = lower.strip_suffix("gib") {
        (s, 1u128 << 30)
    } else if let Some(s) = lower.strip_suffix("mib") {
        (s, 1u128 << 20)
    } else if let Some(s) = lower.strip_suffix("kib") {
        (s, 1u128 << 10)
    } else if let Some(s) = lower.strip_suffix("tb") {
        (s, 1u128 << 40)
    } else if let Some(s) = lower.strip_suffix("gb") {
        (s, 1u128 << 30)
    } else if let Some(s) = lower.strip_suffix("mb") {
        (s, 1u128 << 20)
    } else if let Some(s) = lower.strip_suffix("kb") {
        (s, 1u128 << 10)
    } else if let Some(s) = lower.strip_suffix('b') {
        (s, 1u128)
    } else {
        (lower.as_str(), 1u128 << 30)
    };
    parse_scaled_decimal(number.trim(), unit_bytes)
}

fn parse_scaled_decimal(number: &str, scale: u128) -> Option<u64> {
    if number.is_empty() || number.starts_with('-') || number.starts_with('+') {
        return None;
    }
    let mut parts = number.split('.');
    let whole_str = parts.next()?;
    let frac_str = parts.next();
    if parts.next().is_some() {
        return None;
    }
    if whole_str.is_empty() && frac_str.is_none_or(str::is_empty) {
        return None;
    }
    if !whole_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let whole: u128 = if whole_str.is_empty() {
        0
    } else {
        whole_str.parse().ok()?
    };
    let mut total = whole.checked_mul(scale)?;
    if let Some(frac) = frac_str {
        if !frac.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let frac = &frac[..frac.len().min(9)];
        if !frac.is_empty() {
            let frac_val: u128 = frac.parse().ok()?;
            let denom = 10u128.pow(frac.len() as u32);
            let frac_scaled = (frac_val.checked_mul(scale)? + denom / 2) / denom;
            total = total.checked_add(frac_scaled)?;
        }
    }
    if total == 0 {
        return None;
    }
    u64::try_from(total).ok()
}

pub fn count(value: usize, one: &str, many: &str) -> String {
    format!(
        "{} {}",
        format_u64(value as u64),
        if value == 1 { one } else { many }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn human_units_match_desktop_formatting() {
        assert_eq!(format_cpu(None), "unknown");
        assert_eq!(format_cpu(Some(1000)), "1 core");
        assert_eq!(format_cpu(Some(2000)), "2 cores");
        assert_eq!(format_cpu(Some(500)), "0.5 cores");
        assert_eq!(format_cpu(Some(1500)), "1.5 cores");
        assert_eq!(format_cpu(Some(17)), "0.017 cores");
        assert_eq!(format_cpu(Some(16_000)), "16 cores");
        assert_eq!(format_cpu(Some(10_250)), "10.3 cores");
        assert_eq!(parse_cpu_cores("18446744073709551.615"), Some(u64::MAX));
        assert_eq!(format_cpu(Some(u64::MAX)), "18,446,744,073,709,551.6 cores");

        assert_eq!(format_bytes_opt(None), "unknown");
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1024), "1 KiB");
        assert_eq!(format_bytes(2058), "2 KiB");
        assert_eq!(format_bytes(512 << 20), "512 MiB");
        assert_eq!(format_bytes(3_543_348_019), "3.3 GiB");
        assert_eq!(format_bytes(1_319_413_953_331), "1.2 TiB");
        assert_eq!(format_bytes((1 << 20) - 1), "1 MiB");
    }

    #[test]
    fn short_ids_keep_twelve_characters_and_full_keeps_all() {
        let id = "1f3a9c0d7b2e456789abcdef0123456789abcdef0123456789abcdef01234567";
        assert_eq!(short_id(id), "1f3a9c0d7b2e");
        assert_eq!(display_id(id, false), "1f3a9c0d7b2e");
        assert_eq!(display_id(id, true), id);
        assert_eq!(short_id("abc"), "abc");
    }

    #[test]
    fn prose_wraps_to_terminal_width_capped_at_84() {
        assert_eq!(prose_width(None), 80);
        assert_eq!(prose_width(Some(0)), 80);
        assert_eq!(prose_width(Some(60)), 60);
        assert_eq!(prose_width(Some(80)), 80);
        assert_eq!(prose_width(Some(120)), 84);

        let text = "Save your fleet secret somewhere safe away from this computer with `owc fleet backup <file>`. Anyone with it can act as your fleet. OWC cannot recover it for you.";
        let at_60 = wrap_prose(text, 60);
        assert!(at_60.lines().count() >= 3);
        assert!(
            at_60.lines().all(|line| line.chars().count() <= 60),
            "{at_60}"
        );
        let at_120 = wrap_prose(text, 120);
        assert!(
            at_120.lines().all(|line| line.chars().count() <= 84),
            "{at_120}"
        );
    }

    #[test]
    fn prose_without_spaces_wraps() {
        let text = "オープンウェブの検索結果は、利用者の端末に表示される短い文章です。";
        assert!(wrap_prose(text, 40).lines().count() >= 2);
    }

    #[test]
    fn plain_theme_emits_no_ansi_escape_sequences() {
        let plain = Theme::plain();
        for rendered in [
            plain.heading("Header"),
            plain.muted("Note"),
            plain.ok("✓ Ready"),
            plain.warn("Warning"),
            plain.err("Error"),
            plain.accent("owc status"),
        ] {
            assert!(!rendered.contains("\x1b["), "{rendered:?}");
        }
        let styled = Theme::styled();
        assert!(styled.ok("✓ Ready").contains("\x1b["));
    }

    #[test]
    fn decimal_core_and_gib_inputs_parse_and_reject_zero_or_invalid() {
        assert_eq!(parse_cpu_cores("2"), Some(2000));
        assert_eq!(parse_cpu_cores("0.5"), Some(500));
        assert_eq!(parse_cpu_cores("1.25 cores"), Some(1250));
        assert_eq!(parse_cpu_cores("0.017"), Some(17));
        assert_eq!(parse_cpu_cores("0"), None);
        assert_eq!(parse_cpu_cores("-1"), None);
        assert_eq!(parse_cpu_cores("abc"), None);

        assert_eq!(parse_gib_bytes("2"), Some(2 << 30));
        assert_eq!(parse_gib_bytes("0.5"), Some(512 << 20));
        assert_eq!(parse_gib_bytes("512 MiB"), Some(512 << 20));
        assert_eq!(parse_gib_bytes("3.3 GiB"), Some(3_543_348_019));
        assert_eq!(parse_gib_bytes("0"), None);
        assert_eq!(parse_gib_bytes("-2"), None);
    }

    #[test]
    fn relative_ages_cover_seconds_minutes_hours_and_days() {
        let now = 200_000;
        assert_eq!(format_relative_age(now, now), "just now");
        assert_eq!(format_relative_age(now + 5, now), "just now");
        assert_eq!(format_relative_age(now - 12, now), "12s ago");
        assert_eq!(format_relative_age(now - 180, now), "3m ago");
        assert_eq!(format_relative_age(now - 7200, now), "2h ago");
        assert_eq!(format_relative_age(now - 172_800, now), "2d ago");
    }
}
