use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use crate::parsed::{Index, ParsedRange, Published};
use crate::part::Part;
use crate::readers::{FilePin, ReaderGuard};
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

fn coverage(dir: &Path, part: &Part, index: &Index) -> io::Result<Vec<DocumentsOf>> {
    let mut ready = index.through.clone();
    let mut archives = Vec::new();
    for archive in archives_in(&dir.join("parts").join(part.dir()))? {
        let first = archive.name.first;
        let through = ready.remove(&first).unwrap_or(first - 1);
        if through < first - 1 || through > archive.name.last {
            return Err(corrupt(format!(
                "missing captures in {}",
                archive.path.display()
            )));
        }
        archives.push(DocumentsOf {
            archive,
            files: Vec::new(),
            through,
        });
    }
    if !ready.is_empty() {
        return Err(corrupt(format!("missing archive for {part}")));
    }
    Ok(archives)
}

pub struct ReadView {
    index: Index,
    part: Part,
    archives: Vec<DocumentsOf>,
    pin: Option<Arc<FilePin>>,
}

impl ReadView {
    pub fn open(
        dir: &Path,
        part: Part,
        guard: Option<&ReaderGuard>,
    ) -> io::Result<(Published, Self)> {
        let index = Index::load(dir, &part)?;
        let archives = coverage(dir, &part, &index)?;
        let committed = archives.last().map_or(0, |a| a.archive.name.last);
        let ready = archives.iter().map(DocumentsOf::count).sum();
        let view = index.published(dir, &part, committed, ready)?;
        let pin = guard.map(|reader| {
            let mut paths = Vec::new();
            for range in &index.ranges {
                paths.extend(range.pieces.iter().map(|p| p.folder(&index.root)));
                if let Some(streams) = &range.streams {
                    let folder = streams.folder(&index.root);
                    paths.extend(streams.files.iter().map(|f| f.path(&folder)));
                    paths.push(folder);
                }
            }
            reader.pin(paths)
        });
        Ok((
            view,
            Self {
                index,
                part,
                archives,
                pin,
            },
        ))
    }

    pub fn check(&self) -> io::Result<()> {
        for of in self.archives.iter().filter(|a| !a.ready()) {
            crate::Records::open(&self.part, &of.archive, crate::Bodies::None)?;
        }
        for range in &self.index.ranges {
            range.check_files(&self.index.root)?;
        }
        Ok(())
    }

    pub fn ready_files(&self, guard: &ReaderGuard, deadline: Instant) -> io::Result<PartFiles> {
        if let Some(pin) = &self.pin {
            guard.retain(pin.clone());
        }
        if self.archives.iter().any(|a| !a.ready()) {
            guard.readers().check_rows().map_err(io::Error::other)?;
        }
        let mut archives = self.archives.clone();
        archives.retain(|a| a.count() != 0);
        for of in archives.iter_mut().filter(|a| !a.ready()) {
            of.archive = of.archive.prefix(&self.part, of.through, deadline)?;
        }
        files(self.part.clone(), &self.index, archives)
    }

    pub fn each_record(
        &self,
        deadline: Instant,
        mut take: impl FnMut(crate::Stored, bool) -> io::Result<()>,
    ) -> io::Result<()> {
        for of in &self.archives {
            let mut records = crate::Records::open(&self.part, &of.archive, crate::Bodies::None)?;
            while let Some(record) = records.read_before(Some(deadline))? {
                let ready = record.sequence <= of.through;
                take(record, ready)?;
            }
        }
        Ok(())
    }

    pub fn ready_ids(&self, take: impl FnMut([u8; 32]) -> io::Result<()>) -> io::Result<()> {
        self.index.each_id(take)
    }

    pub fn each_input(
        &self,
        deadline: Option<Instant>,
        mut take: impl FnMut([u8; 32], bool) -> io::Result<()>,
    ) -> io::Result<()> {
        self.index.each_id(|id| take(id, true))?;
        for of in self.archives.iter().filter(|a| !a.ready()) {
            let mut records = crate::Records::open(&self.part, &of.archive, crate::Bodies::None)?;
            while let Some(record) = records.read_before(deadline)? {
                if record.sequence > of.through {
                    take(record.capture_id, false)?;
                }
            }
        }
        Ok(())
    }
}

pub fn parsed_outcomes(
    dir: &Path,
    part: Part,
    ids: &[[u8; 32]],
) -> io::Result<HashMap<[u8; 32], bool>> {
    if !dir.join("parts").join(part.dir()).try_exists()?
        && !dir.join("index/parsed").join(part.dir()).try_exists()?
    {
        return Ok(HashMap::new());
    }
    let mut found = HashMap::new();
    let wanted = ids.iter().copied().collect::<HashSet<_>>();
    ReadView::open(dir, part, None)?
        .1
        .each_input(None, |id, ready| {
            if wanted.contains(&id) {
                found.insert(id, ready);
            }
            Ok(())
        })?;
    Ok(found)
}

pub fn published_part(
    dir: &Path,
    part: &Part,
    check: impl Fn(&ParsedRange) -> bool,
) -> io::Result<Option<Published>> {
    let (view, read) = ReadView::open(dir, part.clone(), None)?;
    if view.committed == 0 {
        return Ok(None);
    }
    let index = read.index;
    for (range, description) in index
        .ranges
        .iter()
        .filter(|r| r.count() > 0)
        .zip(&view.ranges)
    {
        if check(description) {
            range.check_files(&index.root)?;
        }
    }
    Ok(Some(view))
}

pub fn snapshot_part(dir: &Path, part: Part) -> io::Result<(Published, PartFiles)> {
    let (view, read) = ReadView::open(dir, part, None)?;
    Ok((view, files(read.part, &read.index, read.archives)?))
}

fn files(part: Part, index: &Index, mut archives: Vec<DocumentsOf>) -> io::Result<PartFiles> {
    let mut by_archive = BTreeMap::<u64, Vec<RowsFile>>::new();
    let mut ranges = Vec::new();
    let mut parsed_bytes = 0;
    for range in &index.ranges {
        let mut files = Vec::new();
        for piece in &range.pieces {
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
        if let Some(streams) = &range.streams {
            let folder = streams.folder(&index.root);
            for file in &streams.files {
                let source = file.snapshot(&folder)?;
                parsed_bytes += source.bytes;
                let mut offset = 0;
                for &(archive, count) in &file.documents {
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
    for of in &mut archives {
        let archive = &of.archive;
        of.files = by_archive.remove(&archive.name.first).unwrap_or_default();
        if of.through < archive.name.first
            && archive.length.is_none()
            && let Some(folder) = legacy_folder(&archive.path)?
        {
            let sources = legacy_files(&folder)?;
            parsed_bytes += sources.iter().map(|f| f.bytes).sum::<u64>();
            of.through = archive.name.last;
            of.files.extend(
                sources
                    .iter()
                    .filter(|f| f.table == RowsTable::Documents)
                    .cloned(),
            );
            ranges[0].extend(sources);
        }
    }
    if !by_archive.is_empty() {
        return Err(corrupt(format!("missing archive for {part}")));
    }
    Ok(PartFiles {
        part,
        archives,
        ranges,
        parsed_bytes,
    })
}

pub fn snapshot(dir: &Path) -> io::Result<Vec<PartFiles>> {
    let mut parts = Vec::new();
    for part in parts_on_disk(dir)? {
        let index = Index::load(dir, &part)?;
        let archives = coverage(dir, &part, &index)?;
        parts.push(files(part, &index, archives)?);
    }
    for folder in crate::sealed::folders(dir, false)? {
        let catalog = crate::sealed::Catalog::read(&folder)?;
        for entry in catalog.active {
            parts.push(entry.view.files(&folder)?);
        }
    }
    Ok(parts)
}
