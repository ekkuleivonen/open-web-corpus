use std::fmt::Write as _;
#[cfg(unix)]
use std::fs::{self, DirBuilder, File};
#[cfg(not(unix))]
use std::fs::{self, File};
use std::io::{self, Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::str::FromStr as _;

use tracing::{Event, Level, Metadata, Subscriber, callsite, field, metadata::Kind};
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::layer::{Context, Filter, Layer as _, SubscriberExt as _};
use tracing_subscriber::{EnvFilter, Registry};

const FOLDER: &str = "logs";
const PREFIX: &str = "logs";
const SUFFIX: &str = "jsonl";
const DAYS_KEPT: usize = 7;
const READ_BYTES: usize = 32 << 20;
const DEFAULT_LEVELS: &str = "warn,owc=info,chromiumoxide::handler=error";
const PROTOCOL_TARGET: &str = "iroh::protocol";
const RELAY_TARGET: &str = "iroh::socket::transports::relay::actor";

struct QuietCallsite;

impl tracing::Callsite for QuietCallsite {
    fn set_interest(&self, _: tracing::subscriber::Interest) {}

    fn metadata(&self) -> &Metadata<'_> {
        unreachable!()
    }
}

static QUIET_CALLSITE: QuietCallsite = QuietCallsite;

fn debug_metadata(target: &'static str) -> Metadata<'static> {
    Metadata::new(
        "routine",
        target,
        Level::DEBUG,
        None,
        None,
        Some(target),
        field::FieldSet::new(&[], callsite::Identifier(&QUIET_CALLSITE)),
        Kind::EVENT,
    )
}

fn routine_target(target: &str) -> Option<&'static str> {
    match target {
        PROTOCOL_TARGET => Some(PROTOCOL_TARGET),
        RELAY_TARGET => Some(RELAY_TARGET),
        _ => None,
    }
}

fn is_routine(target: &str, message: &str) -> bool {
    match target {
        PROTOCOL_TARGET => {
            (message.starts_with("Ignoring connection: accepting failed: ")
                && (message.contains("authentication failed") || message.contains("timed out")))
                || (message.starts_with("Ignoring connection: invalid handshake: ")
                    && (message.contains("timed out")
                        || message.contains("reset by peer")
                        || message.contains("closed by peer")))
        }
        RELAY_TARGET => message.contains("The relay is rate-limiting this endpoint"),
        _ => false,
    }
}

#[derive(Default)]
struct Message(String);

impl field::Visit for Message {
    fn record_str(&mut self, field: &field::Field, value: &str) {
        if field.name() == "message" {
            self.0.clear();
            self.0.push_str(value);
        }
    }

    fn record_debug(&mut self, field: &field::Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.0.clear();
            let _ = write!(self.0, "{value:?}");
        }
    }
}

struct LogFilter {
    levels: EnvFilter,
}

impl<S: Subscriber> Filter<S> for LogFilter {
    fn enabled(&self, meta: &Metadata<'_>, cx: &Context<'_, S>) -> bool {
        Filter::enabled(&self.levels, meta, cx)
    }

    fn callsite_enabled(&self, meta: &'static Metadata<'static>) -> tracing::subscriber::Interest {
        let interest = Filter::<S>::callsite_enabled(&self.levels, meta);
        if interest.is_never() {
            return interest;
        }
        if *meta.level() == Level::WARN && routine_target(meta.target()).is_some() {
            return tracing::subscriber::Interest::sometimes();
        }
        interest
    }

    fn event_enabled(&self, event: &Event<'_>, cx: &Context<'_, S>) -> bool {
        if !Filter::event_enabled(&self.levels, event, cx) {
            return false;
        }
        let meta = event.metadata();
        if *meta.level() == Level::WARN
            && let Some(target) = routine_target(meta.target())
        {
            let mut message = Message::default();
            event.record(&mut message);
            if is_routine(target, &message.0) {
                return self.levels.enabled(&debug_metadata(target), cx.clone());
            }
        }
        true
    }

    fn max_level_hint(&self) -> Option<LevelFilter> {
        Filter::<S>::max_level_hint(&self.levels)
    }

    fn on_new_span(
        &self,
        attrs: &tracing::span::Attributes<'_>,
        id: &tracing::span::Id,
        ctx: Context<'_, S>,
    ) {
        Filter::on_new_span(&self.levels, attrs, id, ctx);
    }

    fn on_record(
        &self,
        id: &tracing::span::Id,
        values: &tracing::span::Record<'_>,
        ctx: Context<'_, S>,
    ) {
        Filter::on_record(&self.levels, id, values, ctx);
    }

    fn on_enter(&self, id: &tracing::span::Id, ctx: Context<'_, S>) {
        Filter::on_enter(&self.levels, id, ctx);
    }

    fn on_exit(&self, id: &tracing::span::Id, ctx: Context<'_, S>) {
        Filter::on_exit(&self.levels, id, ctx);
    }

    fn on_close(&self, id: tracing::span::Id, ctx: Context<'_, S>) {
        Filter::on_close(&self.levels, id, ctx);
    }
}

pub fn subscriber(data: &Path) -> io::Result<impl Subscriber + Send + Sync + 'static> {
    let levels =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(DEFAULT_LEVELS));
    subscriber_with_levels(data, levels)
}

#[cfg(unix)]
fn create_private_dir(folder: &Path) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(folder)?;
    fs::set_permissions(folder, fs::Permissions::from_mode(0o700))
}

#[cfg(not(unix))]
fn create_private_dir(folder: &Path) -> io::Result<()> {
    fs::create_dir_all(folder)
}

#[cfg(unix)]
fn file_key(_path: &Path, metadata: &fs::Metadata) -> String {
    use std::os::unix::fs::MetadataExt as _;
    metadata.ino().to_string()
}

#[cfg(windows)]
fn file_key(path: &Path, metadata: &fs::Metadata) -> String {
    use std::os::windows::fs::MetadataExt as _;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    format!("{name}-{}", metadata.creation_time())
}

fn subscriber_with_levels(
    data: &Path,
    levels: EnvFilter,
) -> io::Result<impl Subscriber + Send + Sync + 'static> {
    let folder = folder(data);
    create_private_dir(&folder)?;
    let files = RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix(PREFIX)
        .filename_suffix(SUFFIX)
        .max_log_files(DAYS_KEPT)
        .build(&folder)
        .map_err(io::Error::other)?;
    let layer = tracing_subscriber::fmt::layer()
        .json()
        .flatten_event(true)
        .with_current_span(false)
        .with_span_list(false)
        .with_ansi(false)
        .with_writer(files)
        .with_filter(LogFilter { levels });
    Ok(Registry::default().with(layer))
}

fn folder(data: &Path) -> PathBuf {
    data.join(FOLDER)
}

pub struct Entry {
    pub id: String,
    pub line: String,
}

pub fn recent(data: &Path, limit: usize, at_least: Level) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    let mut budget = READ_BYTES;
    for path in newest_first(&folder(data))? {
        let mut file = match File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        let metadata = file.metadata()?;
        let inode = file_key(&path, &metadata);
        let mut end = metadata.len();
        let mut tail = Vec::<u8>::new();
        while end > 0 {
            let start = end.saturating_sub((64 * 1024).max(tail.len() as u64));
            let mut bytes = vec![0; (end - start) as usize];
            file.seek(SeekFrom::Start(start))?;
            file.read_exact(&mut bytes)?;
            bytes.append(&mut tail);
            let mut offset = bytes.len();
            for line in bytes.split_inclusive(|byte| *byte == b'\n').rev() {
                offset -= line.len();
                if offset == 0 && start != 0 {
                    tail.extend_from_slice(line);
                } else if let Some(text) = complete(line, at_least) {
                    let Some(left) = budget.checked_sub(text.len()) else {
                        return Ok(entries);
                    };
                    budget = left;
                    entries.push(Entry {
                        id: format!("{inode}:{}", start + offset as u64),
                        line: text.to_owned(),
                    });
                    if entries.len() == limit {
                        return Ok(entries);
                    }
                }
            }
            end = start;
        }
    }
    Ok(entries)
}

fn newest_first(folder: &Path) -> io::Result<Vec<PathBuf>> {
    let listing = match fs::read_dir(folder) {
        Ok(listing) => listing,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut names: Vec<String> = listing
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| {
            name.starts_with(&format!("{PREFIX}.")) && name.ends_with(&format!(".{SUFFIX}"))
        })
        .collect();
    names.sort_unstable_by(|a, b| b.cmp(a));
    Ok(names.into_iter().map(|name| folder.join(name)).collect())
}

fn complete(line: &[u8], at_least: Level) -> Option<&str> {
    let text = std::str::from_utf8(line.strip_suffix(b"\n")?).ok()?;
    let fields: serde_json::Map<String, serde_json::Value> = serde_json::from_str(text).ok()?;
    fields.get("timestamp")?.as_str()?;
    fields.get("message")?.as_str()?;
    let level = Level::from_str(fields.get("level")?.as_str()?).ok()?;
    (level <= at_least).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written(data: &Path, at_least: Level) -> Vec<serde_json::Value> {
        recent(data, usize::MAX, at_least)
            .unwrap()
            .iter()
            .map(|entry| serde_json::from_str(&entry.line).unwrap())
            .collect()
    }

    #[test]
    fn an_event_becomes_one_line_with_its_level_message_and_fields() {
        let data = tempfile::tempdir().unwrap();
        let awkward = "a \"quoted\"\nline\\with\ttabs and \u{1} and ü";
        tracing::subscriber::with_default(subscriber(data.path()).unwrap(), || {
            tracing::warn!(target: "owc::test", value = awkward, took_ms = 1.5, "said");
        });
        let lines = written(data.path(), Level::TRACE);
        assert_eq!(lines.len(), 1);
        let line = &lines[0];
        assert_eq!(line["level"], "WARN");
        assert_eq!(line["message"], "said");
        assert_eq!(line["value"], awkward);
        assert_eq!(line["took_ms"], 1.5);
        assert!(line["timestamp"].as_str().unwrap().ends_with('Z'));
    }

    #[test]
    fn recent_entries_can_be_limited_to_a_level_and_above() {
        let data = tempfile::tempdir().unwrap();
        tracing::subscriber::with_default(subscriber(data.path()).unwrap(), || {
            tracing::error!(target: "owc::test", "broke");
            tracing::warn!(target: "owc::test", "wobbled");
            tracing::info!(target: "owc::test", "went");
            tracing::debug!(target: "owc::test", "hidden by default");
        });
        let messages = |at_least| {
            written(data.path(), at_least)
                .iter()
                .map(|line| line["message"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(messages(Level::TRACE), ["went", "wobbled", "broke"]);
        assert_eq!(messages(Level::WARN), ["wobbled", "broke"]);
        assert_eq!(messages(Level::ERROR), ["broke"]);
    }

    #[cfg(unix)]
    #[test]
    fn only_the_owner_can_read_the_logs() {
        use std::os::unix::fs::PermissionsExt as _;
        let data = tempfile::tempdir().unwrap();
        fs::create_dir(folder(data.path())).unwrap();
        fs::set_permissions(folder(data.path()), fs::Permissions::from_mode(0o755)).unwrap();
        subscriber(data.path()).unwrap();
        let mode = fs::metadata(folder(data.path()))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[test]
    fn recent_entries_read_newest_day_first_keep_their_ids_and_skip_incomplete_lines() {
        let data = tempfile::tempdir().unwrap();
        let logs = folder(data.path());
        fs::create_dir(&logs).unwrap();
        let line = |message: &str| {
            format!("{{\"timestamp\":\"t\",\"level\":\"INFO\",\"message\":\"{message}\"}}\n")
        };
        fs::write(logs.join("logs.2026-12-21.jsonl"), line("first")).unwrap();
        let first = recent(data.path(), 250, Level::TRACE).unwrap().remove(0).id;
        let lines: String = (0..249)
            .map(|i| {
                line(&format!("{i}"))
                    .replace("\"}", &format!("\",\"note\":\"{}\"}}", "x".repeat(1200)))
            })
            .collect();
        fs::write(
            logs.join("logs.2026-12-22.jsonl"),
            format!("{lines}broken\n{}", line("partial").trim_end()),
        )
        .unwrap();
        fs::write(logs.join("other.jsonl"), line("not a log file")).unwrap();
        let entries = recent(data.path(), 250, Level::TRACE).unwrap();
        assert_eq!(entries.len(), 250);
        assert_eq!(entries[249].id, first);
        for (i, entry) in entries[..249].iter().enumerate() {
            let parsed: serde_json::Value = serde_json::from_str(&entry.line).unwrap();
            assert_eq!(parsed["message"], (248 - i).to_string());
        }
        let one = recent(data.path(), 1, Level::TRACE).unwrap();
        assert_eq!((one.len(), &one[0].id), (1, &entries[0].id));
    }

    #[test]
    fn no_folder_means_no_entries() {
        let data = tempfile::tempdir().unwrap();
        assert!(recent(data.path(), 10, Level::TRACE).unwrap().is_empty());
    }

    fn emit_iroh_events() {
        let auth_failed = "detected an error with protocol compliance that was not covered by more specific error codes: authentication failed";
        tracing::warn!(
            target: "iroh::protocol",
            "Ignoring connection: accepting failed: {auth_failed}"
        );
        tracing::warn!(
            target: "iroh::protocol",
            "Ignoring connection: accepting failed: timed out"
        );
        tracing::warn!(
            target: "iroh::protocol",
            "Ignoring connection: invalid handshake: timed out"
        );
        tracing::warn!(
            target: "iroh::protocol",
            "Ignoring connection: accepting failed: CIDs exhausted"
        );
        tracing::warn!(
            target: "iroh::protocol",
            "Accepting incoming connection ended with error: Connection was rejected locally"
        );
        tracing::warn!(
            target: "iroh::protocol",
            "Handling incoming connection ended with error: not a member of this network"
        );
        tracing::warn!(
            target: "iroh::socket::transports::relay::actor",
            "The relay is rate-limiting this endpoint; outbound relay traffic is being throttled. Send less data over the relay, or, if you operate this relay, raise Limits::client_rx."
        );
        tracing::warn!(
            target: "iroh::socket::transports::relay::actor",
            "Relay server reports problem: The relay is rate-limiting this endpoint; outbound relay traffic is being throttled."
        );
        tracing::warn!(
            target: "iroh::socket::transports::relay::actor",
            "Relay server reports problem: Another endpoint connected with the same endpoint id. No more messages will be received."
        );
        tracing::warn!(
            target: "iroh::socket::transports::relay::actor",
            "Dropping received relay packet: channel full"
        );
        tracing::error!(
            target: "iroh::protocol",
            "Ignoring connection: accepting failed: authentication failed"
        );
    }

    #[test]
    fn routine_iroh_connection_and_relay_rate_limit_warnings_are_quiet_by_default() {
        for levels in [DEFAULT_LEVELS, "warn,owc=debug"] {
            let data = tempfile::tempdir().unwrap();
            let sub = subscriber_with_levels(data.path(), EnvFilter::new(levels)).unwrap();
            tracing::subscriber::with_default(sub, emit_iroh_events);
            let mut messages: Vec<String> = written(data.path(), Level::WARN)
                .into_iter()
                .map(|line| line["message"].as_str().unwrap().to_owned())
                .collect();
            messages.reverse();
            assert_eq!(
                messages,
                [
                    "Ignoring connection: accepting failed: CIDs exhausted",
                    "Accepting incoming connection ended with error: Connection was rejected locally",
                    "Handling incoming connection ended with error: not a member of this network",
                    "Relay server reports problem: Another endpoint connected with the same endpoint id. No more messages will be received.",
                    "Dropping received relay packet: channel full",
                    "Ignoring connection: accepting failed: authentication failed",
                ],
                "levels={levels}"
            );
        }
    }

    #[test]
    fn enabling_iroh_debug_restores_routine_connection_and_relay_warnings() {
        let data = tempfile::tempdir().unwrap();
        let sub = subscriber_with_levels(data.path(), EnvFilter::new("warn,iroh=debug")).unwrap();
        tracing::subscriber::with_default(sub, emit_iroh_events);
        let messages: Vec<String> = written(data.path(), Level::WARN)
            .into_iter()
            .map(|line| line["message"].as_str().unwrap().to_owned())
            .collect();
        assert!(
            messages
                .iter()
                .any(|m| m.contains("Ignoring connection: accepting failed:")
                    && m.contains("authentication failed")),
            "{messages:?}"
        );
        assert!(
            messages
                .iter()
                .any(|m| m.starts_with("The relay is rate-limiting this endpoint")),
            "{messages:?}"
        );
    }
}
