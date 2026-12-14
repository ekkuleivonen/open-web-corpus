use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use crate::parsed::{Index, ParsedRange, Published};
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

fn coverage(dir: &Path, part: &Part, index: &Index) -> io::Result<Vec<DocumentsOf>> {
    let mut ready = index.coverage();
    let mut archives = Vec::new();
    for archive in archives_in(&dir.join("parts").join(part.dir()))? {
        let first = archive.name.first;
        let through = ready.remove(&first).unwrap_or(first - 1);
        if through < first - 1 || through > archive.name.last {
            return Err(corrupt(format!(
                "missing visits in {}",
                archive.path.display()
            )));
        }
        archives.push(DocumentsOf {
            archive,
            folders: Vec::new(),
            through,
        });
    }
    if !ready.is_empty() {
        return Err(corrupt(format!("missing archive for {part}")));
    }
    Ok(archives)
}

pub fn published(dir: &Path, check: impl Fn(&ParsedRange) -> bool) -> io::Result<Vec<Published>> {
    parts_on_disk(dir)?
        .into_iter()
        .filter_map(|part| published_part(dir, &part, &check).transpose())
        .collect()
}

pub fn published_part(
    dir: &Path,
    part: &Part,
    check: impl Fn(&ParsedRange) -> bool,
) -> io::Result<Option<Published>> {
    let index = Index::load(dir, part)?;
    let archives = coverage(dir, part, &index)?;
    let committed = archives.last().map_or(0, |a| a.archive.name.last);
    if committed == 0 {
        return Ok(None);
    }
    let ready = archives.iter().map(DocumentsOf::count).sum();
    let view = index.published(dir, part, committed, ready)?;
    for (range, description) in index.ranges.iter().zip(&view.ranges) {
        if check(description) {
            for piece in &range.pieces {
                piece.folder(&index.root)?;
            }
        }
    }
    Ok(Some(view))
}

pub fn snapshot(dir: &Path) -> io::Result<Vec<PartFiles>> {
    let mut parts = Vec::new();
    for part in parts_on_disk(dir)? {
        let index = Index::load(dir, &part)?;
        let mut archives = coverage(dir, &part, &index)?;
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
        for of in &mut archives {
            let archive = &of.archive;
            of.folders = by_archive.remove(&archive.name.first).unwrap_or_default();
            if of.folders.is_empty()
                && archive.length.is_none()
                && let Some((folder, bytes)) = legacy_folder(&archive.path)?
            {
                parsed_bytes += bytes;
                of.through = archive.name.last;
                ranges[0].push(folder.clone());
                of.folders.push(folder);
            }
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
