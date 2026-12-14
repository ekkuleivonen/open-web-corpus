use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use crate::parsed::Index;
use crate::part::Part;
use crate::rows_folder::legacy_folder;
use crate::segment::{Archive, archives_in};
use crate::store::{corrupt, parts_on_disk};

#[derive(Clone, Debug)]
pub struct DocumentsOf {
    pub archive: Archive,
    pub folders: Vec<PathBuf>,
    pub through: u64,
}

impl DocumentsOf {
    pub fn ready(&self) -> bool {
        self.through == self.archive.name.last
    }

    pub fn open(&self) -> bool {
        self.archive.length.is_some()
    }

    pub fn count(&self) -> u64 {
        self.through + 1 - self.archive.name.first
    }
}

#[derive(Clone, Debug)]
pub struct PartFiles {
    pub part: Part,
    pub archives: Vec<DocumentsOf>,
    pub ranges: Vec<Vec<PathBuf>>,
    pub parsed_bytes: u64,
}

pub fn snapshot(dir: &Path) -> io::Result<Vec<PartFiles>> {
    let mut parts = Vec::new();
    for part in parts_on_disk(dir)? {
        let index = Index::load(dir, &part)?;
        let mut coverage = index.coverage();
        let mut by_archive = BTreeMap::<u64, Vec<PathBuf>>::new();
        let mut ranges = Vec::new();
        let mut parsed_bytes = 0;
        for range in index.ranges {
            let mut folders = Vec::new();
            for piece in range.pieces {
                let folder = piece.folder(&index.root)?;
                parsed_bytes += piece.bytes;
                by_archive
                    .entry(piece.archive)
                    .or_default()
                    .push(folder.clone());
                folders.push(folder);
            }
            ranges.push(folders);
        }
        let mut archives = Vec::new();
        for archive in archives_in(&dir.join("parts").join(part.dir()))? {
            let first = archive.name.first;
            let mut folders = by_archive.remove(&first).unwrap_or_default();
            let mut through = coverage.remove(&first).unwrap_or(first - 1);
            if folders.is_empty()
                && archive.length.is_none()
                && let Some((folder, bytes)) = legacy_folder(&archive.path)?
            {
                parsed_bytes += bytes;
                through = archive.name.last;
                ranges[0].push(folder.clone());
                folders.push(folder);
            }
            if through > archive.name.last {
                return Err(corrupt(format!(
                    "missing visits in {}",
                    archive.path.display()
                )));
            }
            archives.push(DocumentsOf {
                archive,
                folders,
                through,
            });
        }
        if !coverage.is_empty() {
            return Err(corrupt(format!("missing archive for {part}")));
        }
        parts.push(PartFiles {
            part,
            archives,
            ranges,
            parsed_bytes,
        });
    }
    Ok(parts)
}
