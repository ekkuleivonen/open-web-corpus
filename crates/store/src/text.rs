use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use owc_parse::{Format, PARSER_VERSION, PageText, ParseLimits, page_text};
use sha2::Digest;
use tantivy::directory::MmapDirectory;
use tantivy::directory::error::OpenReadError;
use tantivy::query::TermQuery;
use tantivy::schema::{
    BytesOptions, FAST, Field, INDEXED, IndexRecordOption, STORED, STRING, Schema,
    TextFieldIndexing, TextOptions, Value,
};
use tantivy::{
    IndexReader, IndexWriter, ReloadPolicy, Searcher, TantivyDocument, TantivyError, Term,
};

use crate::archive::{Bodies, Cursor, Records};
use crate::chunk::{ChunkName, index_chunks_in};
use crate::parsed::Index;
use crate::readers::Readers;
use crate::rows_folder::{damage, readable, stopped};
use crate::search::{TextView, Verified, has_damaged_files};
use crate::segment::Segment;
use crate::store::{Stored, segments_to_build};
use crate::words::Words;

const TEXT_INDEX_VERSION: u32 = 1;
const WRITER_BYTES: usize = 50_000_000;
const MAX_BATCH_CAPTURES: usize = 512;
const MAX_BATCH_BYTES: usize = 16 << 20;
const WORDS: &str = "words";

const PROGRESS: u64 = 0;
pub(crate) const PAGE: u64 = 1;
const MOVED: u64 = 2;

#[derive(Clone, Copy)]
pub(crate) struct Fields {
    kind: Field,
    segment: Field,
    key: Field,
    place: Field,
    pub observed_at: Field,
    pub capture_id: Field,
    pub url: Field,
    pub title: Field,
    pub format: Field,
    pub visible: Field,
    pub text: Field,
    progress: Field,
}

fn schema() -> (Schema, Fields) {
    let words = TextOptions::default().set_indexing_options(
        TextFieldIndexing::default()
            .set_tokenizer(WORDS)
            .set_index_option(IndexRecordOption::WithFreqsAndPositions),
    );
    let mut schema = Schema::builder();
    let fields = Fields {
        kind: schema.add_u64_field("kind", INDEXED | FAST),
        segment: schema.add_text_field("segment", STRING | FAST),
        key: schema.add_bytes_field("key", BytesOptions::default().set_indexed()),
        place: schema.add_u64_field("place", FAST),
        observed_at: schema.add_i64_field("observed_at", STORED),
        capture_id: schema.add_bytes_field("capture_id", STORED),
        url: schema.add_text_field("url", STORED),
        title: schema.add_text_field("title", STORED),
        format: schema.add_text_field("format", STORED),
        visible: schema.add_text_field("visible", STORED),
        text: schema.add_text_field("text", words),
        progress: schema.add_bytes_field("progress", STORED),
    };
    (schema.build(), fields)
}

pub(crate) fn failed(error: TantivyError) -> io::Error {
    let kind = match &error {
        TantivyError::DataCorruption(_)
        | TantivyError::IncompatibleIndex(_)
        | TantivyError::SchemaError(_)
        | TantivyError::OpenReadError(
            OpenReadError::FileDoesNotExist(_) | OpenReadError::IncompatibleIndex(_),
        ) => io::ErrorKind::InvalidData,
        TantivyError::IoError(error)
        | TantivyError::OpenReadError(OpenReadError::IoError {
            io_error: error, ..
        }) if error.raw_os_error().is_none() => io::ErrorKind::InvalidData,
        _ => io::ErrorKind::Other,
    };
    io::Error::new(kind, format!("text index: {error}"))
}

fn key(kind: &str, segment: &str, address: &str) -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    for part in [kind, segment, address] {
        hash.update(&(part.len() as u64).to_be_bytes());
        hash.update(part.as_bytes());
    }
    *hash.finalize().as_bytes()
}

struct TextIndex {
    reader: IndexReader,
    writer: IndexWriter,
    fields: Fields,
}

impl TextIndex {
    fn folder(dir: &Path) -> PathBuf {
        dir.join("index/search")
            .join(format!("v{TEXT_INDEX_VERSION}-{PARSER_VERSION}"))
    }

    fn open(dir: &Path) -> io::Result<(Self, HashMap<Segment, Progress>)> {
        let folder = Self::folder(dir);
        crate::disk::make_dirs(&folder)?;
        for entry in fs::read_dir(folder.parent().unwrap())? {
            let path = entry?.path();
            if path != folder {
                fs::remove_dir_all(path)?;
            }
        }
        let text = Self::open_in(&folder).map_err(failed)?;
        let progress = text.progress()?;
        Ok((text, progress))
    }

    fn open_in(folder: &Path) -> tantivy::Result<Self> {
        let (schema, fields) = schema();
        let index = tantivy::Index::open_or_create(MmapDirectory::open(folder)?, schema)?;
        index.tokenizers().register(WORDS, Words);
        let writer = index.writer_with_num_threads(1, WRITER_BYTES)?;
        let reader = index
            .reader_builder()
            .reload_policy(ReloadPolicy::Manual)
            .try_into()?;
        Ok(Self {
            reader,
            writer,
            fields,
        })
    }

    fn is_damaged(dir: &Path) -> bool {
        let folder = Self::folder(dir);
        match catch_unwind(AssertUnwindSafe(|| has_damaged_files(&folder))) {
            Ok(Ok(damaged)) => damaged,
            Ok(Err(error)) => failed(error).kind() == io::ErrorKind::InvalidData,
            Err(_) => true,
        }
    }

    fn matching(&self, searcher: &Searcher, term: Term) -> io::Result<Vec<TantivyDocument>> {
        let query = TermQuery::new(term, IndexRecordOption::Basic);
        searcher
            .search(&query, &tantivy::collector::DocSetCollector)
            .map_err(failed)?
            .into_iter()
            .map(|at| searcher.doc(at).map_err(failed))
            .collect()
    }

    fn progress(&self) -> io::Result<HashMap<Segment, Progress>> {
        let term = Term::from_field_u64(self.fields.kind, PROGRESS);
        self.matching(&self.reader.searcher(), term)?
            .iter()
            .map(|document| {
                document
                    .get_first(self.fields.progress)
                    .and_then(|value| value.as_bytes())
                    .and_then(|bytes| minicbor::decode(bytes).ok())
                    .ok_or_else(|| damage("the text index has damaged progress".into()))
            })
            .collect()
    }

    fn newest(&self, searcher: &Searcher, key: &[u8; 32]) -> io::Result<Option<Newest>> {
        let term = Term::from_field_bytes(self.fields.key, key);
        let found = self.matching(searcher, term)?;
        let Some(document) = found.first() else {
            return Ok(None);
        };
        let newest = document
            .get_first(self.fields.observed_at)
            .and_then(|value| value.as_i64())
            .zip(
                document
                    .get_first(self.fields.capture_id)
                    .and_then(|value| value.as_bytes())
                    .and_then(|id| id.try_into().ok()),
            )
            .map(|(observed_at, id)| (observed_at, Reverse(id)))
            .ok_or_else(|| damage("the text index has a damaged page".into()))?;
        Ok(Some(newest))
    }
}

type Newest = (i64, Reverse<[u8; 32]>);
type Progress = Vec<ChunkName>;
type Tables = BTreeMap<u64, u64>;
type Page<'a> = ([u8; 32], &'a Segment, &'a Stored);

fn age(row: &Stored) -> Newest {
    (row.record.observed_at, Reverse(row.capture_id))
}

#[derive(Default)]
struct Batch {
    rows: Vec<(Segment, Stored)>,
    bytes: usize,
    progress: HashMap<Segment, Progress>,
    cursors: HashMap<Segment, (u64, Cursor)>,
    stale: HashSet<Segment>,
}

impl Batch {
    fn is_full(&self) -> bool {
        self.rows.len() >= MAX_BATCH_CAPTURES || self.bytes >= MAX_BATCH_BYTES
    }

    fn is_empty(&self) -> bool {
        self.progress.is_empty() && self.stale.is_empty()
    }
}

struct Builder {
    dir: PathBuf,
    readers: Arc<Readers>,
    limits: ParseLimits,
    text: TextIndex,
    progress: HashMap<Segment, Progress>,
    cursors: HashMap<Segment, (u64, Cursor)>,
    verified: Verified,
}

fn matches_progress(chunks: &[crate::IndexChunk], tables: &Tables, progress: &[ChunkName]) -> bool {
    let mut chunks = chunks.iter();
    progress.iter().all(|done| {
        let Some(chunk) = chunks.find(|chunk| chunk.name.first == done.first) else {
            return false;
        };
        tables.get(&done.first).is_some_and(|&t| t >= done.last)
            && (done.last < chunk.name.last || done == &chunk.name)
    })
}

impl Builder {
    fn new(dir: PathBuf, readers: Arc<Readers>, limits: ParseLimits) -> io::Result<Self> {
        let (text, progress) = TextIndex::open(&dir)?;
        let builder = Self {
            dir,
            readers,
            limits,
            text,
            progress,
            cursors: HashMap::new(),
            verified: Verified::default(),
        };
        builder.publish()?;
        Ok(builder)
    }

    fn publish(&self) -> io::Result<()> {
        let processed = self
            .progress
            .iter()
            .map(|(segment, chunks)| {
                let count = chunks.iter().map(|chunk| chunk.last + 1 - chunk.first);
                (segment.clone(), count.sum())
            })
            .collect();
        let view = TextView::new(
            self.text.reader.searcher(),
            self.text.fields,
            processed,
            self.verified.clone(),
            TextIndex::folder(&self.dir),
        );
        view.verify().map_err(failed)?;
        view.forget_other_files();
        self.readers.publish_text(Ok(view));
        Ok(())
    }

    fn pass(&mut self, stop: &AtomicBool, report: &mut dyn FnMut(io::Error)) -> io::Result<bool> {
        let (segments, complete) = segments_to_build(&self.dir, &self.readers, report)?;
        let present: HashSet<&Segment> = segments.iter().collect();
        let mut batch = Batch {
            stale: self
                .progress
                .keys()
                .filter(|segment| complete && !present.contains(segment))
                .cloned()
                .collect(),
            ..Batch::default()
        };
        let mut more = false;
        for segment in &segments {
            if stop.load(Ordering::Relaxed) {
                return Err(stopped());
            }
            match self.gather(segment, &mut batch, stop, report) {
                Ok(unfinished) => more |= unfinished,
                Err(error) if stop.load(Ordering::Relaxed) => return Err(error),
                Err(error) => {
                    self.cursors.remove(segment);
                    if crate::store::damaged_file(&error) && !self.readers.damage.at(&segment.site)
                    {
                        let path = self.dir.join("parts").join(segment.dir());
                        self.readers.damage.record_file(
                            &segment.site,
                            &path,
                            crate::Stamp::read(&path).ok(),
                        );
                    }
                    report(error);
                }
            }
            if batch.is_full() {
                self.apply(std::mem::take(&mut batch), stop)?;
            }
        }
        if !batch.is_empty() {
            self.apply(batch, stop)?;
        }
        Ok(more)
    }

    fn gather(
        &self,
        segment: &Segment,
        batch: &mut Batch,
        stop: &AtomicBool,
        report: &mut dyn FnMut(io::Error),
    ) -> io::Result<bool> {
        let _guard = self.readers.enter();
        let tables = Index::load(&self.dir, segment)?.through;
        let mut chunks = index_chunks_in(&self.dir.join("parts").join(segment.dir()))?;
        for chunk in &mut chunks {
            chunk.damage = Some(self.readers.damage.clone());
        }
        let mut progress = self.progress.get(segment).cloned().unwrap_or_default();
        let mut cursor = self.cursors.get(segment).cloned();
        let stale = !matches_progress(&chunks, &tables, &progress);
        if stale {
            progress.clear();
            cursor = None;
        }
        let first_row = batch.rows.len();
        let first_bytes = batch.bytes;
        let mut more = false;
        let mut at = 0;
        for chunk in &chunks {
            let first = chunk.name.first;
            let done = progress.get(at).filter(|entry| entry.first == first);
            let through = done.map_or(first - 1, |entry| entry.last);
            let ready = tables.get(&first).copied().unwrap_or(first - 1);
            if through >= ready {
                at += usize::from(done.is_some());
                continue;
            }
            let start = batch.rows.len();
            let bytes = batch.bytes;
            let mut read = || -> io::Result<Option<Cursor>> {
                let mut records = Records::open(segment, chunk, Bodies::All)?;
                if let Some(done) = done {
                    let reached = match cursor.take() {
                        Some((id, cursor))
                            if id == first
                                && cursor.next == through + 1
                                && cursor.file == records.cursor.file =>
                        {
                            cursor
                        }
                        _ => skip(segment, chunk, through, stop)?,
                    };
                    if reached.hash.clone().finalize().as_slice() != done.id {
                        return Ok(None);
                    }
                    records.resume(&reached)?;
                }
                while records.cursor.next <= ready && !batch.is_full() {
                    if stop.load(Ordering::Relaxed) {
                        return Err(stopped());
                    }
                    let row = records.read()?.ok_or_else(|| {
                        damage(format!("missing capture in {}", chunk.path.display()))
                    })?;
                    batch.bytes += row.document.as_ref().map_or(0, Vec::len);
                    batch.rows.push((segment.clone(), row));
                }
                Ok(Some(records.cursor))
            };
            let reached = match read() {
                Ok(Some(reached)) => reached,
                Ok(None) => {
                    batch.rows.truncate(first_row);
                    batch.bytes = first_bytes;
                    batch.stale.insert(segment.clone());
                    batch.cursors.remove(segment);
                    return Ok(true);
                }
                Err(error) => {
                    batch.rows.truncate(start);
                    batch.bytes = bytes;
                    if stop.load(Ordering::Relaxed) {
                        return Err(error);
                    }
                    if crate::store::damaged_file(&error) && !self.readers.damage.at(&segment.site)
                    {
                        self.readers.damage.record_file(
                            &segment.site,
                            &chunk.path,
                            crate::Stamp::read(&chunk.path).ok(),
                        );
                    }
                    report(error);
                    at += usize::from(done.is_some());
                    continue;
                }
            };
            let last = reached.next - 1;
            let entry = ChunkName {
                first,
                last,
                id: reached.hash.clone().finalize().into(),
            };
            if done.is_some() {
                progress[at] = entry;
            } else {
                progress.insert(at, entry);
            }
            at += 1;
            if last < chunk.name.last || chunk.length.is_some() {
                batch.cursors.insert(segment.clone(), (first, reached));
            }
            if last < ready || batch.is_full() {
                more = true;
                break;
            }
        }
        if stale {
            batch.stale.insert(segment.clone());
        }
        if batch.rows.len() > first_row {
            batch.progress.insert(segment.clone(), progress);
        }
        Ok(more)
    }

    fn apply(&mut self, batch: Batch, stop: &AtomicBool) -> io::Result<()> {
        self.write(&batch, stop)?;
        self.text.reader.reload().map_err(failed)?;
        for segment in batch.stale.iter().chain(batch.progress.keys()) {
            self.progress.remove(segment);
            self.cursors.remove(segment);
        }
        self.progress.extend(batch.progress);
        self.cursors.extend(batch.cursors);
        self.publish()
    }

    fn write(&mut self, batch: &Batch, stop: &AtomicBool) -> io::Result<()> {
        let pages = self.current(batch)?;
        let texts = read_texts(&pages, self.limits, stop)?;
        let fields = self.text.fields;
        let writer = &mut self.text.writer;
        for segment in &batch.stale {
            writer.delete_term(Term::from_field_text(fields.segment, &segment.to_string()));
        }
        for ((key, segment, row), text) in pages.iter().zip(texts) {
            writer.delete_term(Term::from_field_bytes(fields.key, key));
            let mut page = TantivyDocument::new();
            page.add_text(fields.segment, segment.to_string());
            page.add_bytes(fields.key, key);
            page.add_i64(fields.observed_at, row.record.observed_at);
            page.add_bytes(fields.capture_id, &row.capture_id);
            match text {
                Some(text) => {
                    let url = &row.record.url;
                    page.add_u64(fields.kind, PAGE);
                    page.add_u64(fields.place, owc_ranking::place_of_address(url));
                    page.add_text(fields.url, url);
                    if let Some(format) = &row.record.format {
                        page.add_text(fields.format, format);
                    }
                    if let Some(title) = &text.title {
                        page.add_text(fields.title, title);
                        page.add_text(fields.text, title);
                    }
                    if !text.text.is_empty() {
                        page.add_text(fields.visible, &text.text);
                        page.add_text(fields.text, &text.text);
                    }
                    page.add_text(fields.text, url);
                }
                None => page.add_u64(fields.kind, MOVED),
            }
            writer.add_document(page).map_err(failed)?;
        }
        for (segment, progress) in &batch.progress {
            let name = segment.to_string();
            let key = key("progress", &name, "");
            writer.delete_term(Term::from_field_bytes(fields.key, &key));
            let mut document = TantivyDocument::new();
            document.add_u64(fields.kind, PROGRESS);
            document.add_text(fields.segment, name);
            document.add_bytes(fields.key, &key);
            document.add_bytes(
                fields.progress,
                &minicbor::to_vec((segment, progress)).map_err(io::Error::other)?,
            );
            writer.add_document(document).map_err(failed)?;
        }
        writer.commit().map_err(failed)?;
        Ok(())
    }

    fn current<'a>(&self, batch: &'a Batch) -> io::Result<Vec<Page<'a>>> {
        let mut newest: HashMap<[u8; 32], (&Segment, &Stored)> = HashMap::new();
        for (segment, row) in &batch.rows {
            if !row.record.flags().is_empty() {
                continue;
            }
            let kept = newest
                .entry(key("page", &segment.to_string(), &row.record.url))
                .or_insert((segment, row));
            if age(row) > age(kept.1) {
                *kept = (segment, row);
            }
        }
        let searcher = self.text.reader.searcher();
        let mut pages = Vec::with_capacity(newest.len());
        for (key, (segment, row)) in newest {
            if batch.stale.contains(segment)
                || self
                    .text
                    .newest(&searcher, &key)?
                    .is_none_or(|kept| age(row) > kept)
            {
                pages.push((key, segment, row));
            }
        }
        Ok(pages)
    }
}

fn skip(
    segment: &Segment,
    chunk: &crate::IndexChunk,
    through: u64,
    stop: &AtomicBool,
) -> io::Result<Cursor> {
    let mut records = Records::open(segment, chunk, Bodies::None)?;
    while records.cursor.next <= through {
        if stop.load(Ordering::Relaxed) {
            return Err(stopped());
        }
        records
            .read()?
            .ok_or_else(|| damage(format!("missing capture in {}", chunk.path.display())))?;
    }
    Ok(records.cursor)
}

fn read_text(row: &Stored, limits: ParseLimits, stop: &AtomicBool) -> Option<Option<PageText>> {
    if row.record.redirect_url.is_some() {
        return Some(None);
    }
    let Some(document) = row.document.as_deref() else {
        return Some(Some(PageText::default()));
    };
    let (format, content_type) = readable(&row.record, Some(document))
        .map_or((Format::Unparsed, None), |read| {
            (read.format, read.content_type)
        });
    page_text(document, format, content_type.as_deref(), limits, stop).map(Some)
}

fn read_texts(
    pages: &[Page],
    limits: ParseLimits,
    stop: &AtomicBool,
) -> io::Result<Vec<Option<PageText>>> {
    let workers = thread::available_parallelism()
        .map_or(1, usize::from)
        .clamp(1, 4)
        .min(pages.len());
    let next = AtomicUsize::new(0);
    let texts: Vec<Mutex<Option<Option<PageText>>>> =
        pages.iter().map(|_| Mutex::new(None)).collect();
    thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let at = next.fetch_add(1, Ordering::Relaxed);
                    let Some((_, _, row)) = pages.get(at) else {
                        return;
                    };
                    let Some(text) = read_text(row, limits, stop) else {
                        return;
                    };
                    *texts[at].lock().unwrap() = Some(text);
                }
            });
        }
    });
    texts
        .into_iter()
        .map(|text| text.into_inner().unwrap().ok_or_else(stopped))
        .collect()
}

pub fn build_missing_text(dir: &Path, readers: &Arc<Readers>, stop: &AtomicBool) -> io::Result<()> {
    let mut builder = None;
    let mut failed = None;
    while keep_up(&mut builder, dir, readers, stop, &mut |error| {
        failed.get_or_insert(error);
    })? {}
    failed.map_or(Ok(()), Err)
}

pub struct TextBuilder {
    readers: Arc<Readers>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl TextBuilder {
    pub fn start(
        dir: PathBuf,
        readers: Arc<Readers>,
        mut report: impl FnMut(io::Error) + Send + 'static,
    ) -> TextBuilder {
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let watched = readers.clone();
        let thread = thread::spawn(move || {
            let mut builder = None;
            while !stopping.load(Ordering::Relaxed) {
                let before = watched.publication();
                match keep_up(&mut builder, &dir, &watched, &stopping, &mut report) {
                    Ok(true) => continue,
                    Ok(false) => {}
                    Err(_) if stopping.load(Ordering::Relaxed) => return,
                    Err(error) => report(error),
                }
                watched.wait_for_publication(before, &stopping);
            }
        });
        TextBuilder {
            readers,
            stop,
            thread: Some(thread),
        }
    }
}

fn keep_up(
    builder: &mut Option<Builder>,
    dir: &Path,
    readers: &Arc<Readers>,
    stop: &AtomicBool,
    report: &mut dyn FnMut(io::Error),
) -> io::Result<bool> {
    let work = || {
        if builder.is_none() {
            *builder = Some(Builder::new(
                dir.to_owned(),
                readers.clone(),
                ParseLimits::default(),
            )?);
        }
        builder.as_mut().unwrap().pass(stop, report)
    };
    let error = if readers.take_text_suspicion() {
        damage("a search could not read the text index".into())
    } else {
        match catch_unwind(AssertUnwindSafe(work)) {
            Ok(Err(error)) if !stop.load(Ordering::Relaxed) => error,
            Ok(result) => return result,
            Err(_) => damage("the text index could not be read".into()),
        }
    };
    *builder = None;
    if !TextIndex::is_damaged(dir) {
        if !readers.open_text().is_some_and(|text| text.is_ok()) {
            readers.publish_text(Err(error.to_string()));
        }
        return Err(error);
    }
    readers.publish_text(Err("the text index was damaged and is being rebuilt".into()));
    report(error);
    fs::remove_dir_all(TextIndex::folder(dir))?;
    Ok(true)
}

impl Drop for TextBuilder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.readers.published();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests;
