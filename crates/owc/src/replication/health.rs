use std::fs::File;
use std::path::Path;
use std::time::Duration;

use owc_control::{Copies, Problem, SealedFile};
use owc_store::sealed::{self, Catalog};
use tokio::time::Instant;

use super::*;

const FRESH: Duration = Duration::from_secs(180);
pub(crate) const KEEP: &str =
    "keep the data folder as it is, stop the peer and check your backup before changing any file";

pub(crate) fn damaged(path: &Path, detail: impl fmt::Display) -> Problem {
    Problem {
        what: path.display().to_string(),
        detail: detail.to_string(),
        next: KEEP.into(),
    }
}

fn blake3_of(path: &Path) -> std::io::Result<Hash> {
    let mut hasher = blake3::Hasher::new();
    hasher.update_reader(File::open(path)?)?;
    Ok(Hash::from(hasher.finalize()))
}

impl Replication {
    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }

    pub(crate) fn copies_goal(&self) -> u64 {
        u64::from(self.policy.copies.get())
    }

    fn archive_copies(&self, segment: &Segment, now: Instant) -> Option<Copies> {
        let progress = self.progress.lock().unwrap();
        let check = progress.checks.get(segment)?;
        (now.saturating_duration_since(check.at) < FRESH && check.protected.is_some()).then_some(
            Copies {
                confirmed: check.live as u64,
                unknown: check.offline,
            },
        )
    }

    fn part_copies(&self, folder: &Path, range: [u8; 32], now: Instant) -> Option<Copies> {
        let checks = self.copies.checks.lock().unwrap();
        let (at, copies) = checks.get(&(folder.to_owned(), range))?;
        (now.saturating_duration_since(*at) < FRESH).then(|| copies.clone())
    }

    pub(crate) fn sealed_archives(&self, problems: &mut Vec<Problem>) -> Result<Vec<SealedFile>> {
        let now = Instant::now();
        let mut files = Vec::new();
        for segment in disk::inventory(&self.dir)?.into_keys() {
            let original = segment.path(&self.dir, "archive");
            let replica = segment.path(&self.dir, "replicas");
            let (kind, path) = if original.try_exists()? {
                ("archive", original)
            } else {
                ("replica", replica)
            };
            let intact = match segment.check(&path, self.fleets.own.binding.network_id) {
                Ok(_) => true,
                Err(_) if !disk::inventory(&self.dir)?.contains_key(&segment) => continue,
                Err(error) => {
                    problems.push(damaged(&path, format!("{error:#}")));
                    false
                }
            };
            files.push(SealedFile {
                kind: kind.into(),
                path: path.display().to_string(),
                hash: segment.hash.to_hex().to_string(),
                bytes: path.metadata().map_or(0, |m| m.len()),
                intact,
                copies: self.archive_copies(&segment, now),
            });
        }
        Ok(files)
    }

    pub(crate) fn sealed_parts(&self, problems: &mut Vec<Problem>) -> Result<Vec<SealedFile>> {
        let now = Instant::now();
        let mut files = Vec::new();
        for writer in [true, false] {
            for folder in sealed::folders(&self.dir, writer)? {
                let catalog = match Catalog::read(&folder) {
                    Ok(catalog) => catalog,
                    Err(error) => {
                        problems.push(damaged(&folder.join("current"), error));
                        continue;
                    }
                };
                let mut seen = BTreeSet::new();
                for entry in &catalog.active {
                    let copies = self.part_copies(&folder, entry.view.range.id, now);
                    for blob in &entry.view.blobs {
                        let path = blob.path(&folder);
                        if !seen.insert(path.clone()) {
                            continue;
                        }
                        let hash = Hash::from_bytes(*blob.hash);
                        let found = match path.metadata() {
                            Ok(meta) if meta.len() != blob.bytes => Err(format!(
                                "holds {} bytes, but {} were sealed",
                                meta.len(),
                                blob.bytes
                            )),
                            Ok(_) => match blake3_of(&path) {
                                Ok(found) if found == hash => Ok(()),
                                Ok(_) => Err("does not match its sealed hash".to_owned()),
                                Err(error) => Err(error.to_string()),
                            },
                            Err(error) => Err(error.to_string()),
                        };
                        if let Err(detail) = &found {
                            if Catalog::read(&folder)
                                .is_ok_and(|now| !now.blobs().any(|b| b.path(&folder) == path))
                            {
                                continue;
                            }
                            problems.push(damaged(&path, detail));
                        }
                        files.push(SealedFile {
                            kind: "parsed".into(),
                            path: path.display().to_string(),
                            hash: hash.to_hex().to_string(),
                            bytes: blob.bytes,
                            intact: found.is_ok(),
                            copies: copies.clone(),
                        });
                    }
                }
            }
        }
        Ok(files)
    }

    pub(crate) fn check_databases(&self, problems: &mut Vec<Problem>) -> Result<u64> {
        let mut checked = 0;
        for name in [
            super::parsed::DATABASE,
            super::records::DIRECTORY,
            owc_crawl::index::DATABASE,
        ] {
            let path = self.dir.join(name);
            if !path.try_exists()? {
                continue;
            }
            let copy = tempfile::Builder::new()
                .prefix(".doctor-")
                .tempfile_in(path.parent().unwrap())?;
            let answer = (|| {
                let mut db = rusqlite::Connection::open(copy.path())?;
                {
                    let _permit = self.database.blocking_lock();
                    let source = rusqlite::Connection::open_with_flags(
                        &path,
                        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
                    )?;
                    rusqlite::backup::Backup::new(&source, &mut db)?.step(-1)?;
                }
                let mut statement = db.prepare("PRAGMA integrity_check")?;
                statement
                    .query_map([], |row| row.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()
            })();
            checked += 1;
            match answer {
                Ok(lines) if lines == ["ok"] => {}
                Ok(lines) => problems.push(damaged(&path, lines.join("; "))),
                Err(error) => problems.push(damaged(&path, error)),
            }
        }
        Ok(checked)
    }
}
