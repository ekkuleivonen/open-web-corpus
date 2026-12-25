use std::collections::{BTreeMap, HashSet};
use std::io;
use std::path::Path;
use std::sync::Arc;

use crate::RowsFile;
use crate::chunk::{IndexChunk, index_chunks_in};
use crate::parsed::{Index, ParsedRange, Published};
use crate::readers::{FilePin, ReaderGuard};
use crate::segment::Segment;
use crate::store::{corrupt, segments_on_disk};

#[derive(Clone, Debug)]
pub struct DocumentsOf {
    pub archive: IndexChunk,
    pub files: Vec<RowsFile>,
    pub through: u64,
    pub allow_missing_text: bool,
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
    pub segments_of_site: u32,
    pub archives: Vec<DocumentsOf>,
    pub ranges: Vec<Vec<RowsFile>>,
    pub parsed_bytes: u64,
    pub ready_only: bool,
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
            allow_missing_text: false,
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
        let mut archives = coverage(dir, &segment, &index)?;
        if let Some(reader) = guard {
            for of in &mut archives {
                of.archive.damage = Some(reader.readers().damage.clone());
            }
        }
        let committed = archives.last().map_or(0, |a| a.archive.name.last);
        let ready = archives.iter().map(DocumentsOf::count).sum();
        let view = index.published(dir, &segment, committed, ready)?;
        let pin = guard.map(|reader| {
            let mut paths = Vec::new();
            for range in &index.ranges {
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

    pub fn ready_captures(&self, guard: &ReaderGuard, ids: Vec<[u8; 32]>) -> io::Result<u64> {
        self.check()?;
        let files = self.ready_files(guard)?;
        let mut asked: HashSet<_> = ids
            .into_iter()
            .map(|id| blake3::Hash::from(id).to_hex())
            .collect();
        let total = asked.len();
        for source in files
            .ranges
            .iter()
            .flatten()
            .filter(|f| f.table == crate::RowsTable::Captures)
        {
            for batch in crate::read_rows_batches(source, Some(&[0]), 8192)? {
                let batch = batch?;
                let column = batch
                    .column(0)
                    .as_any()
                    .downcast_ref::<arrow_array::StringArray>()
                    .ok_or_else(|| corrupt("invalid capture IDs".into()))?;
                for id in column.iter().flatten() {
                    asked.remove(id);
                    if asked.is_empty() {
                        return Ok(total as u64);
                    }
                }
            }
        }
        Ok((total - asked.len()) as u64)
    }

    pub fn ready_prefix(&self) -> u64 {
        self.archives
            .iter()
            .find(|a| !a.ready())
            .or(self.archives.last())
            .map_or(0, |a| a.through)
    }

    fn check_open_archives(&self) -> io::Result<()> {
        for of in self.archives.iter().filter(|a| !a.ready()) {
            crate::Records::open(&self.segment, &of.archive, crate::Bodies::None)?;
        }
        Ok(())
    }

    pub fn check(&self) -> io::Result<()> {
        self.check_open_archives()?;
        for range in &self.index.ranges {
            range.check_files(&self.index.root)?;
        }
        Ok(())
    }

    pub fn ready_files(&self, guard: &ReaderGuard) -> io::Result<SegmentFiles> {
        if let Some(pin) = &self.pin {
            guard.retain(pin.clone());
        }
        if self.archives.iter().any(|a| !a.ready()) {
            guard.readers().check_rows().map_err(io::Error::other)?;
        }
        self.check_open_archives()?;
        let mut archives = self.archives.clone();
        archives.retain(|a| a.count() != 0);
        files(self.segment.clone(), &self.index, archives, true)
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
    Ok((
        view,
        files(read.segment, &read.index, read.archives, false)?,
    ))
}

fn files(
    segment: Segment,
    index: &Index,
    mut archives: Vec<DocumentsOf>,
    ready_only: bool,
) -> io::Result<SegmentFiles> {
    let mut by_archive = BTreeMap::<u64, Vec<RowsFile>>::new();
    let mut ranges = Vec::new();
    let mut parsed_bytes = 0;
    for range in &index.ranges {
        let range_bounds = range
            .streams
            .as_ref()
            .and_then(|s| s.summary.as_ref())
            .map(|summary| Box::new((summary.first.clone(), summary.last.clone())));
        let mut files = Vec::new();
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
        segments_of_site: 1,
        archives,
        ranges,
        parsed_bytes,
        ready_only,
    })
}

pub fn least_segments(key: &str) -> Option<(String, u32)> {
    let (site, number) = owc_ranking::split_segment_key(key)?;
    (number > 0).then(|| (site.to_owned(), (number + 1).next_power_of_two()))
}

pub fn snapshot(dir: &Path) -> io::Result<Vec<SegmentFiles>> {
    let mut segments = Vec::new();
    for segment in segments_on_disk(dir)? {
        let index = Index::load(dir, &segment)?;
        let archives = coverage(dir, &segment, &index)?;
        segments.push(files(segment, &index, archives, false)?);
    }
    let mut counts = BTreeMap::<String, u32>::new();
    for (site, count) in segments
        .iter()
        .filter_map(|files| least_segments(&files.segment.site))
    {
        let known = counts.entry(site).or_insert(count);
        *known = count.max(*known);
    }
    for files in &mut segments {
        let site = owc_ranking::root_site(&files.segment.site);
        files.segments_of_site = counts.get(site).copied().unwrap_or(1);
    }
    Ok(segments)
}
