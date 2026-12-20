use std::path::Path;

use owc_control::{Problem, SealedFile};

use super::*;

pub(crate) const KEEP: &str =
    "keep the data folder as it is, stop the peer and check your backup before changing any file";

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

    pub(crate) fn check_piece_files(&self, problems: &mut Vec<Problem>) {
        let _writes = self.piece_writes.lock().unwrap();
        let dir = self.dir.join("pieces");
        let sites = match pieces::inventory(&self.dir) {
            Ok(sites) => sites,
            Err(error) => {
                problems.push(damaged(&dir, error));
                return;
            }
        };
        for site in sites.keys() {
            if !matches!(
                pieces::stored(&self.dir, &self.fleets, site),
                pieces::Stored::Valid(_)
            ) {
                problems.push(damaged(
                    &dir.join(format!("-{site}")),
                    "unreadable or invalid signed piece count",
                ));
            }
        }
    }

    pub(crate) fn sealed_archives(&self, problems: &mut Vec<Problem>) -> Result<Vec<SealedFile>> {
        let mut files = Vec::new();
        for segment in disk::inventory(&self.dir)? {
            let path = segment.path(&self.dir);
            let intact = match segment.check(&path, self.fleets.own.binding.network_id) {
                Ok(_) => true,
                Err(_) if !disk::inventory(&self.dir)?.contains(&segment) => continue,
                Err(error) => {
                    problems.push(damaged(&path, format!("{error:#}")));
                    false
                }
            };
            files.push(SealedFile {
                kind: "archive".into(),
                path: path.display().to_string(),
                hash: segment.hash.to_hex().to_string(),
                bytes: path.metadata().map_or(0, |m| m.len()),
                intact,
            });
        }
        Ok(files)
    }
}
