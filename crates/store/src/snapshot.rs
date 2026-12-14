use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use crate::parsed::Index;
use crate::part::Part;
use crate::rows_folder::legacy_folder;
use crate::segment::{Archive, archives_in};
use crate::store::{corrupt, parts_on_disk};
use crate::streams::legacy_files;
use crate::{RowsFile, RowsTable};

#[derive(Clone, Debug)]
pub struct DocumentsOf {
    pub archive: Archive,
    pub files: Vec<RowsFile>,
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
    pub ranges: Vec<Vec<RowsFile>>,
    pub parsed_bytes: u64,
}

pub fn snapshot(dir: &Path) -> io::Result<Vec<PartFiles>> {
    let mut parts = Vec::new();
    for part in parts_on_disk(dir)? {
        let index = Index::load(dir, &part)?;
        let mut coverage = index.through;
        let mut by_archive = BTreeMap::<u64, Vec<RowsFile>>::new();
        let mut ranges = Vec::new();
        let mut parsed_bytes = 0;
        for range in index.ranges {
            let mut files = Vec::new();
            for piece in range.pieces {
                let sources = piece.files(&index.root)?;
                parsed_bytes += piece.bytes;
                by_archive.entry(piece.archive).or_default().extend(
                    sources
                        .iter()
                        .filter(|f| f.table == RowsTable::Documents)
                        .cloned(),
                );
                files.extend(sources);
            }
            if let Some(streams) = range.streams {
                let folder = streams.folder(&index.root);
                for file in streams.files {
                    let source = file.snapshot(&folder)?;
                    parsed_bytes += source.bytes;
                    let mut offset = 0;
                    for (archive, count) in file.documents {
                        let mut slice = source.clone();
                        slice.slice = Some((offset, count));
                        by_archive.entry(archive).or_default().push(slice);
                        offset += count;
                    }
                    files.push(source);
                }
            }
            ranges.push(files);
        }
        let mut archives = Vec::new();
        for archive in archives_in(&dir.join("parts").join(part.dir()))? {
            let first = archive.name.first;
            let mut files = by_archive.remove(&first).unwrap_or_default();
            let mut through = coverage.remove(&first).unwrap_or(first - 1);
            if through < first
                && archive.length.is_none()
                && let Some(folder) = legacy_folder(&archive.path)?
            {
                let sources = legacy_files(&folder)?;
                parsed_bytes += sources.iter().map(|f| f.bytes).sum::<u64>();
                through = archive.name.last;
                files.extend(
                    sources
                        .iter()
                        .filter(|f| f.table == RowsTable::Documents)
                        .cloned(),
                );
                ranges[0].extend(sources);
            }
            if through > archive.name.last {
                return Err(corrupt(format!(
                    "missing visits in {}",
                    archive.path.display()
                )));
            }
            archives.push(DocumentsOf {
                archive,
                files,
                through,
            });
        }
        if !coverage.is_empty() || !by_archive.is_empty() {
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
