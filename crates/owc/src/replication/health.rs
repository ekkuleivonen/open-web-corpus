use std::path::Path;

use owc_control::{Problem, SealedFile};

use super::*;

pub(crate) const KEEP: &str =
    "keep the data folder as it is, stop the peer and check your backup before changing any file";

pub(crate) const MENDED: &str =
    "nothing: the peer put a good copy from another archiver in its place";

pub(crate) fn damaged(path: &Path, detail: impl fmt::Display) -> Problem {
    Problem {
        what: path.display().to_string(),
        detail: detail.to_string(),
        next: KEEP.into(),
    }
}

impl Replication {
    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }

    pub(crate) fn damaged_lists(&self) -> impl Iterator<Item = String> {
        disk::damaged_lists(&self.dir)
            .into_iter()
            .flatten()
            .map(|(file, detail)| format!("{detail} {}", file.display()))
            .chain(self.uptime.lock().unwrap().problem())
    }

    pub(crate) fn check_segment_files(&self, problems: &mut Vec<Problem>) {
        let _writes = self.segment_writes.lock().unwrap();
        let dir = self.dir.join("pieces");
        let sites = match segments::inventory(&self.dir) {
            Ok(sites) => sites,
            Err(error) => {
                problems.push(damaged(&dir, error));
                return;
            }
        };
        for site in sites.keys() {
            if !matches!(
                segments::stored(&self.dir, &self.fleets, site),
                segments::Stored::Valid(_)
            ) {
                problems.push(damaged(
                    &dir.join(format!("-{site}")),
                    "unreadable or invalid signed segment count",
                ));
            }
        }
    }

    pub(crate) fn sealed_chunks(&self, problems: &mut Vec<Problem>) -> Result<Vec<SealedFile>> {
        let mut files = Vec::new();
        for chunk in disk::inventory(&self.dir)? {
            let path = chunk.path(&self.dir);
            let before = disk::Stamp::read(&path);
            let intact = match chunk.check(&path, self.fleets.own.binding.network_id) {
                Ok(_) => true,
                Err(_) if !disk::inventory(&self.dir)?.contains(&chunk) => continue,
                Err(error) if !disk::damaged_content(&error) => return Err(error),
                Err(error) => {
                    if let (Ok(stamp), Ok(writer)) = (before, self.archive_writer()) {
                        writer.with_store(|store| store.report_damage(&path, stamp));
                    }
                    problems.push(damaged(&path, format!("{error:#}")));
                    false
                }
            };
            files.push(SealedFile {
                kind: "archive".into(),
                path: path.display().to_string(),
                hash: chunk.hash.to_hex().to_string(),
                bytes: path.metadata().map_or(0, |m| m.len()),
                intact,
            });
        }
        Ok(files)
    }
}
