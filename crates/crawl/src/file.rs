use iroh_tickets::endpoint::EndpointTicket;
use owc_store::hex;
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Running,
    Finished,
    Capped,
    Failed,
    Cancelled,
    Unconfirmed { peer: EndpointTicket, id: [u8; 32] },
}

impl State {
    fn encode(&self) -> String {
        match self {
            State::Running => "running".into(),
            State::Finished => "finished".into(),
            State::Capped => "capped".into(),
            State::Cancelled => "cancelled".into(),
            State::Failed => "failed".into(),
            State::Unconfirmed { peer, id } => format!("unconfirmed {peer} {}", hex(id)),
        }
    }

    fn parse(text: &str) -> Option<State> {
        if let Some(pending) = text.strip_prefix("unconfirmed ") {
            let (peer, hash) = pending.split_once(' ')?;
            let mut id = [0; 32];
            if hash.len() != 64 {
                return None;
            }
            for (i, byte) in id.iter_mut().enumerate() {
                *byte = u8::from_str_radix(hash.get(2 * i..2 * i + 2)?, 16).ok()?;
            }
            return Some(Self::Unconfirmed {
                peer: peer.parse().ok()?,
                id,
            });
        }
        [
            State::Running,
            State::Finished,
            State::Capped,
            State::Failed,
            State::Cancelled,
        ]
        .into_iter()
        .find(|state| state.encode() == text)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrawlFile {
    pub id: String,
    pub pattern: String,
    pub from: Option<String>,
    pub limit: u64,
    pub state: State,
}

fn crawls_dir(data: &Path) -> PathBuf {
    data.join("crawls")
}

pub(crate) fn valid_id(name: &str) -> bool {
    name.split_once('p').is_some_and(|(time, process)| {
        !time.is_empty()
            && time.bytes().all(|byte| byte.is_ascii_hexdigit())
            && !process.is_empty()
            && process.bytes().all(|byte| byte.is_ascii_digit())
    })
}

impl CrawlFile {
    pub fn write(&self, data: &Path) -> io::Result<()> {
        let dir = crawls_dir(data);
        if !dir.is_dir() {
            fs::create_dir_all(&dir)?;
            File::open(data)?.sync_all()?;
        }
        let mut text = format!(
            "pattern {}\nlimit {}\nstate {}\n",
            self.pattern,
            self.limit,
            self.state.encode()
        );
        if let Some(from) = &self.from {
            text.push_str(&format!("from {from}\n"));
        }
        let unfinished = dir.join(format!("{}.tmp", self.id));
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&unfinished)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        fs::rename(&unfinished, dir.join(&self.id))?;
        File::open(&dir)?.sync_all()
    }

    fn read(path: &Path) -> io::Result<CrawlFile> {
        let text = fs::read_to_string(path)?;
        let field = |name: &str| {
            text.lines()
                .find_map(|line| line.strip_prefix(name)?.strip_prefix(' '))
                .map(str::to_owned)
        };
        let damaged = || {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{} cannot be read", path.display()),
            )
        };
        if let Some(kind) = field("queue")
            && (kind != "sqlite"
                || !path
                    .with_extension("sqlite")
                    .metadata()
                    .is_ok_and(|m| m.is_file() && m.len() > 0))
        {
            return Err(io::Error::other(format!(
                "missing queue for {}",
                path.display()
            )));
        }
        Ok(CrawlFile {
            id: path
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(damaged)?
                .to_owned(),
            pattern: field("pattern").ok_or_else(damaged)?,
            from: field("from"),
            limit: field("limit")
                .and_then(|limit| limit.parse().ok())
                .ok_or_else(damaged)?,
            state: field("state")
                .as_deref()
                .and_then(State::parse)
                .ok_or_else(damaged)?,
        })
    }

    pub fn recover(data: &Path, store: &mut owc_store::Store) -> io::Result<()> {
        let mut pending = HashSet::new();
        let mut ended = HashSet::new();
        let index = crate::index::Index::read(data).map_err(io::Error::other)?;
        for file in Self::all(data)? {
            let path = crawls_dir(data).join(format!("{}.sqlite", file.id));
            if file.state == State::Running
                && let Some(db) = &index
                && db.record(&file.id).map_err(io::Error::other)?.is_some()
            {
                if !path.try_exists()? || path.metadata()?.len() == 0 {
                    let reason = format!("missing queue for {}", file.id);
                    crate::index::Index::open(data)
                        .and_then(|mut index| {
                            index.phase(&file.id, crate::index::Phase::Failed, Some(&reason), None)
                        })
                        .map_err(io::Error::other)?;
                    eprintln!("owc: {reason}; cannot resume this crawl");
                    continue;
                }
                crate::queue::reconcile(data, &path, &file, store.peer(), store.fleet_binding())
                    .map_err(io::Error::other)?;
            }
            if matches!(file.state, State::Running | State::Unconfirmed { .. }) {
                pending.insert(file.id);
            } else {
                ended.insert(file.id);
            }
        }
        let dir = crawls_dir(data);
        if dir.is_dir() {
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                let name = entry.file_name();
                let Some(name) = name.to_str() else { continue };
                let kind = entry.file_type()?;
                if kind.is_file()
                    && let Some((id, "sqlite" | "sqlite-wal" | "sqlite-shm")) = name.split_once('.')
                    && ended.contains(id)
                {
                    fs::remove_file(entry.path())?;
                }
                if kind.is_dir()
                    && let Some((id, _)) =
                        name.strip_prefix(".queue-").and_then(|s| s.split_once('-'))
                    && (pending.contains(id) || ended.contains(id))
                    && fs::read_dir(entry.path())?.all(|item| {
                        item.is_ok_and(|file| {
                            file.file_type().is_ok_and(|kind| kind.is_file())
                                && matches!(
                                    file.file_name().to_str(),
                                    Some("queue" | "queue-wal" | "queue-shm" | "queue-journal")
                                )
                        })
                    })
                {
                    fs::remove_dir_all(entry.path())?;
                    continue;
                }
                if kind.is_dir()
                    && name
                        .strip_prefix("-crawl-")
                        .and_then(|id| id.strip_suffix(".retired"))
                        .is_some_and(valid_id)
                    && fs::read_dir(entry.path())?.all(|item| {
                        item.is_ok_and(|file| {
                            file.file_name() == "head"
                                || file.path().extension().is_some_and(|e| e == "offsets")
                        })
                    })
                {
                    fs::remove_dir_all(entry.path())?;
                }
            }
        }
        store.retain_progress(|id| !valid_id(id) || pending.contains(id))
    }

    pub fn all(data: &Path) -> io::Result<Vec<CrawlFile>> {
        let dir = crawls_dir(data);
        let mut files = crate::index::Index::read(data)
            .and_then(|db| db.map(|db| db.local_files()).transpose())
            .map_err(io::Error::other)?
            .unwrap_or_default();
        if !dir.is_dir() {
            return Ok(files);
        }
        let known = files.iter().map(|f| f.id.clone()).collect::<HashSet<_>>();
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            if path.extension().is_some_and(|extension| extension == "tmp") {
                fs::remove_file(path)?;
            } else {
                let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                    continue;
                };
                if valid_id(name) && !known.contains(name) {
                    files.push(CrawlFile::read(&path)?);
                }
            }
        }
        files.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(files)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crawl(id: &str) -> CrawlFile {
        CrawlFile {
            id: id.to_owned(),
            pattern: "https://example.com/*".to_owned(),
            from: None,
            limit: 10,
            state: State::Running,
        }
    }

    #[test]
    fn files_that_are_not_crawls_are_left_alone() {
        let data = tempfile::tempdir().unwrap();
        crawl("18eea1p7").write(data.path()).unwrap();
        fs::write(data.path().join("crawls/.DS_Store"), b"\0\x01").unwrap();
        fs::write(data.path().join("crawls/notes"), b"mine").unwrap();
        assert_eq!(CrawlFile::all(data.path()).unwrap(), [crawl("18eea1p7")]);
    }

    #[test]
    fn recovery_only_keeps_old_input_for_unfinished_crawls() {
        use owc_store::{CaptureRecord, Part, Store};
        let data = crate::test_peer::folder().unwrap();
        let mut store = Store::open(data.path()).unwrap();
        for id in ["18p1", "18p2", "18p3", "18p4"] {
            let mut file = crawl(id);
            file.state = match id {
                "18p1" => State::Finished,
                "18p2" => State::Failed,
                _ => State::Running,
            };
            if id != "18p3" {
                file.write(data.path()).unwrap();
            }
            let capture = store
                .prepare(
                    CaptureRecord::new("https://example.com/", 1, id),
                    None,
                    None,
                )
                .unwrap();
            let part = Part {
                site: String::new(),
                prefix: format!("crawl-{id}"),
            };
            store.keep_rows(&part, &capture).unwrap();
        }
        drop(store);
        let mut store = Store::open(data.path()).unwrap();
        let old = data.path().join("crawls/-crawl-18p5.retired");
        fs::create_dir(&old).unwrap();
        let dir = data.path().join("crawls");
        let building = dir.join(".queue-18p4-interrupted");
        fs::create_dir(&building).unwrap();
        fs::write(building.join("queue"), b"incomplete").unwrap();
        for name in [
            "18p1.sqlite",
            "18p2.sqlite-wal",
            "18p3.sqlite",
            "18p4.sqlite",
        ] {
            fs::write(dir.join(name), b"queue").unwrap();
        }
        CrawlFile::recover(data.path(), &mut store).unwrap();
        assert!(!old.exists());
        assert!(!building.exists());
        assert!(!dir.join("18p1.sqlite").exists());
        assert!(!dir.join("18p2.sqlite-wal").exists());
        assert!(dir.join("18p3.sqlite").exists());
        assert!(dir.join("18p4.sqlite").exists());
        assert_eq!(store.parts().len(), 1);
        assert_eq!(store.parts()[0].prefix, "crawl-18p4");
        assert_eq!(store.records(&store.parts()[0]).unwrap().len(), 1);
    }

    #[test]
    fn a_lost_queue_is_not_an_invitation_to_recreate_a_crawl_from_local_pages() {
        let data = crate::test_peer::folder().unwrap();
        let file = crawl("18eea1p7");
        let mut index = crate::index::Index::open(data.path()).unwrap();
        let mut store = owc_store::Store::open(data.path()).unwrap();
        index
            .start(&file, store.peer(), store.fleet_binding())
            .unwrap();
        index.append(&file.id, [Ok([1; 32])]).unwrap();
        let other = crawl("18eea2p7");
        index
            .start(&other, store.peer(), store.fleet_binding())
            .unwrap();
        let mut done = crawl("18eea3p7");
        done.state = State::Finished;
        done.write(data.path()).unwrap();
        let dir = crawls_dir(data.path());
        fs::write(dir.join("18eea2p7.sqlite"), []).unwrap();
        fs::write(dir.join("18eea3p7.sqlite"), b"old").unwrap();
        CrawlFile::recover(data.path(), &mut store).unwrap();
        assert!(!dir.join("18eea3p7.sqlite").exists());
        let files = CrawlFile::all(data.path()).unwrap();
        assert_eq!(files.len(), 3);
        assert_eq!(files[0].state, State::Failed);
        assert_eq!(files[1].state, State::Failed);
        let failed = index.record(&file.id).unwrap().unwrap().0;
        assert_eq!((failed.status(), failed.archived), ("failed", 1));
        index.verify(&failed).unwrap();
    }

    #[test]
    fn a_damaged_crawl_file_is_reported_not_skipped() {
        let data = tempfile::tempdir().unwrap();
        crawl("18eea1p7").write(data.path()).unwrap();
        fs::write(data.path().join("crawls/18eea2p8"), b"pattern only\n").unwrap();
        assert!(CrawlFile::all(data.path()).is_err());
    }
}
