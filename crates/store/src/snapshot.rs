use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use crate::chunk::{IndexChunk, index_chunks_in};
use crate::parsed::{Index, ParsedRange, Published};
use crate::readers::{FilePin, ReaderGuard};
use crate::segment::Segment;
use crate::store::{corrupt, segments_on_disk};
use crate::{RowsFile, RowsTable};

#[derive(Clone, Debug)]
pub struct DocumentsOf {
    pub archive: IndexChunk,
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
pub struct SegmentFiles {
    pub segment: Segment,
    pub archives: Vec<DocumentsOf>,
    pub ranges: Vec<Vec<RowsFile>>,
    pub parsed_bytes: u64,
}

fn coverage(dir: &Path, segment: &Segment, index: &Index) -> io::Result<Vec<DocumentsOf>> {
    let mut ready = index.through.clone();
    let mut archives = Vec::new();
    for archive in index_chunks_in(&dir.join("parts").join(segment.dir()))? {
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
        return Err(corrupt(format!("missing archive for {segment}")));
    }
    Ok(archives)
}

pub struct ReadView {
    index: Index,
    segment: Segment,
    archives: Vec<DocumentsOf>,
    pin: Option<Arc<FilePin>>,
}

impl ReadView {
    pub fn open(
        dir: &Path,
        segment: Segment,
        guard: Option<&ReaderGuard>,
    ) -> io::Result<(Published, Self)> {
        let index = Index::load(dir, &segment)?;
        let archives = coverage(dir, &segment, &index)?;
        let committed = archives.last().map_or(0, |a| a.archive.name.last);
        let ready = archives.iter().map(DocumentsOf::count).sum();
        let view = index.published(dir, &segment, committed, ready)?;
        let pin = guard.map(|reader| {
            let mut paths = Vec::new();
            for range in &index.ranges {
                paths.extend(range.batches.iter().map(|p| p.folder(&index.root)));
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
                segment,
                archives,
                pin,
            },
        ))
    }

    pub fn ready_prefix(&self) -> u64 {
        self.archives
            .iter()
            .find(|a| !a.ready())
            .or(self.archives.last())
            .map_or(0, |a| a.through)
    }

    pub fn check(&self) -> io::Result<()> {
        for of in self.archives.iter().filter(|a| !a.ready()) {
            crate::Records::open(&self.segment, &of.archive, crate::Bodies::None)?;
        }
        for range in &self.index.ranges {
            range.check_files(&self.index.root)?;
        }
        Ok(())
    }

    pub fn ready_files(&self, guard: &ReaderGuard, deadline: Instant) -> io::Result<SegmentFiles> {
        if let Some(pin) = &self.pin {
            guard.retain(pin.clone());
        }
        if self.archives.iter().any(|a| !a.ready()) {
            guard.readers().check_rows().map_err(io::Error::other)?;
        }
        let mut archives = self.archives.clone();
        archives.retain(|a| a.count() != 0);
        for of in archives.iter_mut().filter(|a| !a.ready()) {
            of.archive = of.archive.prefix(&self.segment, of.through, deadline)?;
        }
        files(self.segment.clone(), &self.index, archives)
    }
}

pub fn published_segment(
    dir: &Path,
    segment: &Segment,
    check: impl Fn(&ParsedRange) -> bool,
) -> io::Result<Option<Published>> {
    let (view, read) = ReadView::open(dir, segment.clone(), None)?;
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

pub fn snapshot_segment(dir: &Path, segment: Segment) -> io::Result<(Published, SegmentFiles)> {
    let (view, read) = ReadView::open(dir, segment, None)?;
    Ok((view, files(read.segment, &read.index, read.archives)?))
}

fn files(
    segment: Segment,
    index: &Index,
    mut archives: Vec<DocumentsOf>,
) -> io::Result<SegmentFiles> {
    let mut by_archive = BTreeMap::<u64, Vec<RowsFile>>::new();
    let mut ranges = Vec::new();
    let mut parsed_bytes = 0;
    for range in &index.ranges {
        let mut range_bounds: Option<Box<(crate::ParsedKey, crate::ParsedKey)>> = None;
        let mut complete_bounds = true;
        for summary in range
            .batches
            .iter()
            .map(|b| b.summary.as_ref())
            .chain(range.streams.iter().map(|s| s.summary.as_ref()))
        {
            let Some(summary) = summary else {
                complete_bounds = false;
                break;
            };
            match &mut range_bounds {
                None => {
                    range_bounds = Some(Box::new((summary.first.clone(), summary.last.clone())))
                }
                Some(bounds) => {
                    if summary.first < bounds.0 {
                        bounds.0 = summary.first.clone();
                    }
                    if summary.last > bounds.1 {
                        bounds.1 = summary.last.clone();
                    }
                }
            }
        }
        if !complete_bounds {
            range_bounds = None;
        }
        let mut files = Vec::new();
        for batch in &range.batches {
            let mut sources = batch.files(&index.root)?;
            for source in &mut sources {
                source.bounds = range_bounds.clone();
            }
            parsed_bytes += batch.bytes;
            by_archive.entry(batch.archive).or_default().extend(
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
                let mut source = file.snapshot(&folder)?;
                source.bounds = range_bounds.clone();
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
    }
    if !by_archive.is_empty() {
        return Err(corrupt(format!("missing archive for {segment}")));
    }
    Ok(SegmentFiles {
        segment,
        archives,
        ranges,
        parsed_bytes,
    })
}

pub fn snapshot(dir: &Path) -> io::Result<Vec<SegmentFiles>> {
    let mut segments = Vec::new();
    for segment in segments_on_disk(dir)? {
        let index = Index::load(dir, &segment)?;
        let archives = coverage(dir, &segment, &index)?;
        segments.push(files(segment, &index, archives)?);
    }
    Ok(segments)
}
