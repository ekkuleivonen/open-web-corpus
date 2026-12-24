use std::fs::{self, DirBuilder, File};
use std::io::{self, Read as _, Seek as _, SeekFrom};
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::str::FromStr as _;

use tracing::{Level, Subscriber};
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::EnvFilter;

const FOLDER: &str = "logs";
const PREFIX: &str = "logs";
const SUFFIX: &str = "jsonl";
const DAYS_KEPT: usize = 7;
const READ_BYTES: usize = 32 << 20;
const DEFAULT_LEVELS: &str = "warn,owc=info,chromiumoxide::handler=error";

pub fn subscriber(data: &Path) -> io::Result<impl Subscriber + Send + Sync + 'static> {
    let folder = folder(data);
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&folder)?;
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700))?;
    let files = RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix(PREFIX)
        .filename_suffix(SUFFIX)
        .max_log_files(DAYS_KEPT)
        .build(&folder)
        .map_err(io::Error::other)?;
    let levels =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(DEFAULT_LEVELS));
    Ok(tracing_subscriber::fmt()
        .json()
        .flatten_event(true)
        .with_current_span(false)
        .with_span_list(false)
        .with_ansi(false)
        .with_env_filter(levels)
        .with_writer(files)
        .finish())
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
        let mut file = match File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        let metadata = file.metadata()?;
        let inode = metadata.ino();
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

    #[test]
    fn only_the_owner_can_read_the_logs() {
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
}
