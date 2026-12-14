use std::fmt::{self, Display, Write as _};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _, Seek as _, SeekFrom, Write as _};
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const NEWEST: &str = "logs.jsonl";
const OLDER: &str = "logs.older.jsonl";
const RENAMED: [(&str, &str); 2] = [("diary.older.jsonl", OLDER), ("diary.jsonl", NEWEST)];
const READ_BYTES: usize = 32 << 20;
const FILE_BYTES: u64 = 16 << 20;
const WAITING_LINES: usize = 4096;
const VALUE_BYTES: usize = 4096;

#[derive(Clone, Default)]
pub struct Logs {
    writer: Option<Arc<Writer>>,
}

struct Writer {
    lines: Mutex<Option<SyncSender<String>>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Logs {
    pub fn open(folder: &Path) -> Logs {
        Logs::open_with(folder, FILE_BYTES)
    }

    fn open_with(folder: &Path, file_bytes: u64) -> Logs {
        let (lines, waiting) = sync_channel(WAITING_LINES);
        let folder = folder.to_owned();
        let thread = std::thread::Builder::new()
            .name("owc-logs".to_owned())
            .spawn(move || keep(&folder, file_bytes, waiting))
            .ok();
        Logs {
            writer: thread.map(|thread| {
                Arc::new(Writer {
                    lines: Mutex::new(Some(lines)),
                    thread: Mutex::new(Some(thread)),
                })
            }),
        }
    }

    pub fn write(&self, line: Line) {
        if let Some(writer) = &self.writer
            && let Some(sender) = writer
                .lines
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_ref()
        {
            let _ = sender.try_send(line.finish());
        }
    }

    pub fn close(&self) {
        if let Some(writer) = &self.writer {
            writer.close();
        }
    }
}

impl Writer {
    fn close(&self) {
        drop(
            self.lines
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take(),
        );
        let thread = self
            .thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(thread) = thread {
            let _ = thread.join();
        }
    }
}

impl fmt::Debug for Logs {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("Logs").finish_non_exhaustive()
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.close();
    }
}

fn keep(folder: &Path, file_bytes: u64, waiting: Receiver<String>) {
    carry_over(folder);
    let newest = folder.join(NEWEST);
    let mut file: Option<(File, u64)> = None;
    for line in waiting {
        let length = line.len() as u64;
        if length > file_bytes {
            continue;
        }
        if file.is_none() {
            file = append(&newest);
        }
        if file
            .as_ref()
            .is_some_and(|(_, size)| size + length > file_bytes)
        {
            drop(file.take());
            if fs::rename(&newest, folder.join(OLDER)).is_err() {
                continue;
            }
            file = OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .mode(0o600)
                .open(&newest)
                .ok()
                .map(|file| (file, 0));
        }
        if let Some((open, size)) = &mut file {
            if open.write_all(line.as_bytes()).is_ok() {
                *size += length;
            } else {
                file = None;
            }
        }
    }
}

fn carry_over(folder: &Path) {
    let missing = |name| matches!(fs::symlink_metadata(folder.join(name)), Err(error) if error.kind() == io::ErrorKind::NotFound);
    if missing(NEWEST) && missing(OLDER) {
        for (old, new) in RENAMED {
            let _ = fs::rename(folder.join(old), folder.join(new));
        }
    }
}

pub struct Entry {
    pub id: String,
    pub line: String,
}

pub fn recent(folder: &Path, limit: usize) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    let mut budget = READ_BYTES;
    let mut previous = None;
    for name in [NEWEST, OLDER] {
        let mut file = match File::open(folder.join(name)) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        let metadata = file.metadata()?;
        let inode = metadata.ino();
        if previous == Some(inode) {
            break;
        }
        previous = Some(inode);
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
                } else if let Some(text) = complete(line) {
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

fn complete(line: &[u8]) -> Option<&str> {
    let text = std::str::from_utf8(line.strip_suffix(b"\n")?).ok()?;
    let fields: serde_json::Map<String, serde_json::Value> = serde_json::from_str(text).ok()?;
    (fields.get("time")?.is_string() && fields.get("what")?.is_string()).then_some(text)
}

fn append(path: &PathBuf) -> Option<(File, u64)> {
    let mut file = OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .mode(0o600)
        .open(path)
        .ok()?;
    let mut size = file.metadata().ok()?.len();
    if size > 0 {
        let mut last = [0];
        file.seek(SeekFrom::End(-1)).ok()?;
        file.read_exact(&mut last).ok()?;
        if last != *b"\n" {
            file.write_all(b"\n").ok()?;
            size += 1;
        }
    }
    Some((file, size))
}

pub struct Line(String);

impl Line {
    pub fn new(what: &str) -> Line {
        Line::at(SystemTime::now(), what)
    }

    fn at(time: SystemTime, what: &str) -> Line {
        let mut text = String::with_capacity(160);
        text.push_str("{\"time\":\"");
        push_time(&mut text, time);
        text.push('"');
        Line(text).text("what", what)
    }

    pub fn text(mut self, key: &str, value: impl Display) -> Line {
        self.key(key);
        self.0.push('"');
        let _ = write!(
            Escaped {
                text: &mut self.0,
                left: VALUE_BYTES,
            },
            "{value}"
        );
        self.0.push('"');
        self
    }

    pub fn number(mut self, key: &str, value: u64) -> Line {
        self.key(key);
        let _ = write!(self.0, "{value}");
        self
    }

    pub fn millis(mut self, key: &str, value: Duration) -> Line {
        self.key(key);
        let _ = write!(self.0, "{:.3}", value.as_secs_f64() * 1000.0);
        self
    }

    pub fn took(self, value: Duration) -> Line {
        self.millis("took_ms", value)
    }

    fn key(&mut self, key: &str) {
        self.0.push_str(",\"");
        let _ = Escaped {
            text: &mut self.0,
            left: usize::MAX,
        }
        .write_str(key);
        self.0.push_str("\":");
    }

    fn finish(mut self) -> String {
        self.0.push_str("}\n");
        self.0
    }
}

struct Escaped<'a> {
    text: &'a mut String,
    left: usize,
}

impl fmt::Write for Escaped<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for character in text.chars() {
            let Some(left) = self.left.checked_sub(character.len_utf8()) else {
                self.left = 0;
                return Err(fmt::Error);
            };
            self.left = left;
            match character {
                '"' => self.text.push_str("\\\""),
                '\\' => self.text.push_str("\\\\"),
                '\n' => self.text.push_str("\\n"),
                character if (character as u32) < 0x20 => {
                    let _ = write!(self.text, "\\u{:04x}", character as u32);
                }
                character => self.text.push(character),
            }
        }
        Ok(())
    }
}

fn push_time(text: &mut String, time: SystemTime) {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let seconds = since.as_secs();
    let days = (seconds / 86_400) as i64;
    let of_day = seconds % 86_400;
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    let _ = write!(
        text,
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:06}Z",
        of_day / 3_600,
        of_day / 60 % 60,
        of_day % 60,
        since.subsec_micros()
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_logs_never_grow_past_their_size_and_keep_the_newest_lines() {
        let folder = tempfile::tempdir().unwrap();
        let logs = Logs::open_with(folder.path(), 1_000);
        for number in 0..500 {
            logs.write(Line::new("counted").number("number", number));
        }
        drop(logs);
        let read = |name| fs::read_to_string(folder.path().join(name)).unwrap();
        let (older, newest) = (read(OLDER), read(NEWEST));
        assert!(older.len() + newest.len() <= 2_000);
        let numbers: Vec<u64> = older
            .lines()
            .chain(newest.lines())
            .map(|line| {
                serde_json::from_str::<serde_json::Value>(line).unwrap()["number"]
                    .as_u64()
                    .unwrap()
            })
            .collect();
        assert!(numbers.len() > 1_000 / older.lines().next().unwrap().len());
        let first = numbers[0];
        assert_eq!(numbers, (first..500).collect::<Vec<_>>());
    }

    #[test]
    fn only_the_owner_can_read_the_log_files() {
        use std::os::unix::fs::PermissionsExt as _;
        let folder = tempfile::tempdir().unwrap();
        let mode = |name| {
            fs::metadata(folder.path().join(name))
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        };
        let logs = Logs::open_with(folder.path(), 1_000);
        logs.write(Line::new("first"));
        drop(logs);
        assert_eq!(mode(NEWEST), 0o600);
        let logs = Logs::open_with(folder.path(), 1_000);
        for number in 0..50 {
            logs.write(Line::new("counted").number("number", number));
        }
        drop(logs);
        assert_eq!((mode(NEWEST), mode(OLDER)), (0o600, 0o600));
    }

    #[test]
    fn closing_one_copy_writes_every_waiting_line_and_ends_the_others() {
        let folder = tempfile::tempdir().unwrap();
        let logs = Logs::open_with(folder.path(), 1 << 20);
        let copy = logs.clone();
        for number in 0..100 {
            copy.write(Line::new("counted").number("number", number));
        }
        logs.close();
        let count = || {
            fs::read_to_string(folder.path().join(NEWEST))
                .unwrap()
                .lines()
                .count()
        };
        assert_eq!(count(), 100);
        copy.write(Line::new("late"));
        drop(copy);
        assert_eq!(count(), 100);
    }

    #[test]
    fn the_size_holds_for_logs_opened_again() {
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join(NEWEST), "x".repeat(990) + "\n").unwrap();
        let logs = Logs::open_with(folder.path(), 1_000);
        logs.write(Line::new("after"));
        drop(logs);
        let size = fs::metadata(folder.path().join(NEWEST)).unwrap().len();
        assert!(size <= 1_000, "{size}");
    }

    #[test]
    fn a_line_after_a_half_written_one_starts_on_its_own() {
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join(NEWEST), "{\"time\":\"2026-").unwrap();
        let logs = Logs::open_with(folder.path(), 1_000);
        logs.write(Line::new("after"));
        drop(logs);
        let newest = fs::read_to_string(folder.path().join(NEWEST)).unwrap();
        let last: serde_json::Value = serde_json::from_str(newest.lines().last().unwrap()).unwrap();
        assert_eq!(last["what"], "after");
    }

    #[test]
    fn a_failed_swap_of_the_files_keeps_the_newest_lines() {
        let folder = tempfile::tempdir().unwrap();
        fs::create_dir(folder.path().join(OLDER)).unwrap();
        let logs = Logs::open_with(folder.path(), 1_000);
        for number in 0..50 {
            logs.write(Line::new("counted").number("number", number));
        }
        drop(logs);
        let newest = fs::read_to_string(folder.path().join(NEWEST)).unwrap();
        let first: serde_json::Value =
            serde_json::from_str(newest.lines().next().unwrap()).unwrap();
        assert_eq!(first["number"], 0);
    }

    #[test]
    fn recent_entries_keep_their_ids_across_rotation_and_skip_incomplete_lines() {
        let folder = tempfile::tempdir().unwrap();
        let newest = folder.path().join(NEWEST);
        let what = |entry: &Entry| {
            serde_json::from_str::<serde_json::Value>(&entry.line).unwrap()["what"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        fs::write(&newest, "{\"time\":\"a\",\"what\":\"first\"}\n").unwrap();
        let first = recent(folder.path(), 250).unwrap().remove(0).id;
        fs::rename(&newest, folder.path().join(OLDER)).unwrap();
        let lines: String = (0..249)
            .map(|i| {
                format!(
                    "{{\"time\":\"b\",\"what\":\"{i}\",\"note\":\"{}\"}}\n",
                    "x".repeat(1200)
                )
            })
            .collect();
        fs::write(
            &newest,
            format!("{lines}broken\n{{\"time\":\"c\",\"what\":\"partial\"}}"),
        )
        .unwrap();
        let entries = recent(folder.path(), 250).unwrap();
        assert_eq!(entries.len(), 250);
        assert_eq!(entries[249].id, first);
        for (i, entry) in entries[..249].iter().enumerate() {
            assert_eq!(what(entry), (248 - i).to_string());
        }
        let one = recent(folder.path(), 1).unwrap();
        assert_eq!((one.len(), &one[0].id), (1, &entries[0].id));
    }

    #[test]
    fn logs_kept_under_the_old_diary_names_are_carried_over() {
        let folder = tempfile::tempdir().unwrap();
        let line = |what: &str| format!("{{\"time\":\"a\",\"what\":\"{what}\"}}\n");
        fs::write(folder.path().join("diary.older.jsonl"), line("oldest")).unwrap();
        fs::write(folder.path().join("diary.jsonl"), line("before")).unwrap();
        let logs = Logs::open_with(folder.path(), 1_000);
        logs.write(Line::new("after"));
        drop(logs);
        let said: Vec<String> = recent(folder.path(), 250)
            .unwrap()
            .iter()
            .map(|entry| {
                serde_json::from_str::<serde_json::Value>(&entry.line).unwrap()["what"].to_string()
            })
            .collect();
        assert_eq!(said, ["\"after\"", "\"before\"", "\"oldest\""]);
        fs::write(folder.path().join("diary.jsonl"), line("stale")).unwrap();
        drop(Logs::open_with(folder.path(), 1_000));
        assert_eq!(recent(folder.path(), 250).unwrap().len(), 3);
    }

    #[test]
    fn a_line_stays_short_however_long_its_values_are() {
        let long = "\"ü".repeat(2 << 20);
        let line = Line::new("said").text("value", &long).finish();
        assert!(line.len() < 16 << 10, "{}", line.len());
        let parsed: serde_json::Value = serde_json::from_str(&line).unwrap();
        let value = parsed["value"].as_str().unwrap();
        assert!(!value.is_empty() && long.starts_with(value));
    }

    #[test]
    fn a_line_stays_one_line_of_json_whatever_its_values_hold() {
        let awkward = "a \"quoted\"\nline\\with\ttabs and \u{1} and ü";
        let line = Line::at(
            UNIX_EPOCH + Duration::from_micros(1_700_000_000_123_456),
            "said",
        )
        .text("value", awkward)
        .millis("waited_ms", Duration::from_micros(1_500))
        .finish();
        assert_eq!(line.matches('\n').count(), 1);
        let parsed: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(parsed["time"], "2023-11-14T22:13:20.123456Z");
        assert_eq!(parsed["what"], "said");
        assert_eq!(parsed["value"], awkward);
        assert_eq!(parsed["waited_ms"], 1.5);
    }
}
