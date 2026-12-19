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

    pub(crate) fn sealed_archives(&self, problems: &mut Vec<Problem>) -> Result<Vec<SealedFile>> {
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
            });
        }
        Ok(files)
    }
}
