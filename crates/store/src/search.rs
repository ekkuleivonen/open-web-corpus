use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::fmt;
use std::fs;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use tantivy::directory::error::OpenReadError;
use tantivy::directory::{ManagedDirectory, MmapDirectory};
use tantivy::index::SegmentId;
use tantivy::query::{
    Bm25StatisticsProvider, EnableScoring, PhraseQuery, Query, Scorer, TermQuery, Weight,
};
use tantivy::schema::{Field, IndexRecordOption, Value};
use tantivy::snippet::SnippetGenerator;
use tantivy::tokenizer::TextAnalyzer;
use tantivy::{
    DocAddress, DocId, DocSet, Opstamp, Searcher, SegmentReader, TERMINATED, TantivyDocument,
    TantivyError, Term,
};

use crate::readers::{ReaderGuard, Readers};
use crate::rows_folder::{damage, stopped};
use crate::segment::Segment;
use crate::text::{Fields, PAGE, failed};
use crate::words::{Words, asked, has_too_long_word};

const SNIPPET_BYTES: usize = 200;
const PLACE_BITS: u32 = 29;
const CHECK_EVERY: usize = 1024;

pub struct Search {
    phrases: Vec<Vec<(usize, String)>>,
    words: Vec<String>,
}

impl Search {
    pub fn parse(text: &str) -> Result<Search, &'static str> {
        if has_too_long_word(text) {
            return Err("a search cannot have a word of more than 128 characters");
        }
        let mut phrases: Vec<Vec<(usize, String)>> = Vec::new();
        let mut rest = text.trim_start();
        while !rest.is_empty() {
            let (found, after) = match rest.strip_prefix('"') {
                Some(quoted) => {
                    let (quoted, after) = quoted.split_once('"').unwrap_or((quoted, ""));
                    (vec![asked(quoted).concat()], after)
                }
                None => {
                    let (word, after) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
                    (asked(word), after)
                }
            };
            for phrase in found {
                if !phrase.is_empty() && !phrases.contains(&phrase) {
                    phrases.push(phrase);
                }
            }
            rest = after.trim_start();
        }
        let mut words: Vec<String> = Vec::new();
        for (_, word) in phrases.iter().flatten() {
            if !words.contains(word) {
                words.push(word.clone());
            }
        }
        if words.is_empty() {
            return Err("a search needs at least one word to look for");
        }
        Ok(Search { phrases, words })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WordCounts {
    pub pages: u64,
    pub words: u64,
    pub pages_with: Vec<u64>,
}

impl WordCounts {
    pub fn add(&mut self, other: &WordCounts) -> Option<()> {
        self.pages = self.pages.checked_add(other.pages)?;
        self.words = self.words.checked_add(other.words)?;
        if self.pages_with.is_empty() {
            self.pages_with = other.pages_with.clone();
            return Some(());
        }
        if self.pages_with.len() != other.pages_with.len() {
            return None;
        }
        for (all, one) in self.pages_with.iter_mut().zip(&other.pages_with) {
            *all = all.checked_add(*one)?;
        }
        Some(())
    }
}

struct Counted<'a> {
    counts: &'a WordCounts,
    words: &'a [String],
}

impl Bm25StatisticsProvider for Counted<'_> {
    fn total_num_tokens(&self, _: Field) -> tantivy::Result<u64> {
        Ok(self.counts.words.max(1))
    }

    fn total_num_docs(&self) -> tantivy::Result<u64> {
        Ok(self.counts.pages.max(1))
    }

    fn doc_freq(&self, term: &Term) -> tantivy::Result<u64> {
        let value = term.value();
        let at = self
            .words
            .iter()
            .position(|word| Some(word.as_str()) == value.as_str());
        let pages = at.and_then(|at| self.counts.pages_with.get(at));
        Ok(pages.copied().unwrap_or(0).min(self.counts.pages))
    }
}

#[derive(Clone)]
pub(crate) struct TextView {
    searcher: Searcher,
    fields: Fields,
    processed: Arc<HashMap<Segment, u64>>,
    verified: Verified,
    folder: PathBuf,
}

pub(crate) type Verified = Arc<Mutex<HashMap<PathBuf, (u64, SystemTime)>>>;

const FILE_KINDS: [&str; 6] = ["term", "idx", "pos", "store", "fast", "fieldnorm"];

fn files_of(segment: SegmentId, deletions: Option<Opstamp>) -> impl Iterator<Item = PathBuf> {
    let id = segment.uuid_string();
    let deletions = deletions.map(|at| format!("{id}.{at}.del"));
    FILE_KINDS
        .into_iter()
        .map(move |kind| format!("{id}.{kind}"))
        .chain(deletions)
        .map(PathBuf::from)
}

fn files_on_disk(folder: &Path) -> tantivy::Result<ManagedDirectory> {
    ManagedDirectory::wrap(Box::new(MmapDirectory::open(folder)?))
}

fn unsound(file: &Path) -> TantivyError {
    TantivyError::InternalError(format!(
        "{} is missing or does not match its checksum",
        file.display()
    ))
}

pub(crate) fn has_damaged_files(folder: &Path) -> tantivy::Result<bool> {
    let directory = files_on_disk(folder)?;
    let metas = tantivy::Index::open_in_dir(folder)?.load_metas()?;
    for meta in &metas.segments {
        for file in files_of(meta.id(), meta.delete_opstamp()) {
            if !directory.validate_checksum(&file)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

impl fmt::Debug for TextView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TextView").finish_non_exhaustive()
    }
}

impl TextView {
    pub(crate) fn new(
        searcher: Searcher,
        fields: Fields,
        processed: HashMap<Segment, u64>,
        verified: Verified,
        folder: PathBuf,
    ) -> Self {
        Self {
            searcher,
            fields,
            processed: Arc::new(processed),
            verified,
            folder,
        }
    }

    fn files(&self) -> Vec<PathBuf> {
        let readers = self.searcher.segment_readers().iter();
        readers
            .flat_map(|reader| files_of(reader.segment_id(), reader.delete_opstamp()))
            .collect()
    }

    pub(crate) fn verify(&self) -> tantivy::Result<()> {
        self.verify_files(self.files(), false)
    }

    fn check(&self) -> tantivy::Result<()> {
        let on_disk = self.searcher.index().load_metas()?.segments;
        let mut files = self.files();
        for file in on_disk
            .iter()
            .flat_map(|meta| files_of(meta.id(), meta.delete_opstamp()))
        {
            if !files.contains(&file) {
                files.push(file);
            }
        }
        self.verify_files(files, true)
    }

    fn verify_files(&self, files: Vec<PathBuf>, again: bool) -> tantivy::Result<()> {
        let mut fresh = None;
        for file in files {
            let found = match fs::metadata(self.folder.join(&file)) {
                Ok(found) => (found.len(), found.modified()?),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    if self.still_named(&file)? {
                        return Err(unsound(&file));
                    }
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            let known = self.verified.lock().unwrap().get(&file).copied();
            if known.is_some_and(|known| known.0 != found.0) {
                return Err(unsound(&file));
            }
            if !again && known == Some(found) {
                continue;
            }
            let directory = match &fresh {
                Some(directory) => directory,
                None => fresh.insert(files_on_disk(&self.folder)?),
            };
            match directory.validate_checksum(&file) {
                Ok(true) => {}
                Err(OpenReadError::FileDoesNotExist(_)) if !self.still_named(&file)? => continue,
                Ok(false) | Err(OpenReadError::FileDoesNotExist(_)) => return Err(unsound(&file)),
                Err(error) => return Err(error.into()),
            }
            self.verified.lock().unwrap().insert(file, found);
        }
        Ok(())
    }

    fn still_named(&self, file: &Path) -> tantivy::Result<bool> {
        let metas = self.searcher.index().load_metas()?.segments;
        Ok(metas
            .iter()
            .any(|meta| files_of(meta.id(), meta.delete_opstamp()).any(|named| named == file)))
    }

    pub(crate) fn forget_other_files(&self) {
        let files = self.files();
        let mut verified = self.verified.lock().unwrap();
        verified.retain(|file, _| files.contains(file));
    }

    fn choose(
        &self,
        reader: &SegmentReader,
        wanted: &HashMap<String, (u32, u32)>,
        carry_on: &dyn Fn() -> bool,
    ) -> tantivy::Result<Option<(Vec<bool>, u64, u64)>> {
        let mut chosen = vec![false; reader.max_doc() as usize];
        let fast = reader.fast_fields();
        let Some(segments) = fast.str("segment")? else {
            return Ok(Some((chosen, 0, 0)));
        };
        let mut keep = vec![None; segments.num_terms()];
        let mut names = segments.dictionary().stream()?;
        while names.advance() {
            keep[names.term_ord() as usize] = std::str::from_utf8(names.key())
                .ok()
                .and_then(|name| wanted.get(name));
        }
        let kinds = fast.u64("kind")?;
        let places = fast.u64("place")?;
        let lengths = reader.get_fieldnorms_reader(self.fields.text)?;
        let (mut pages, mut words) = (0, 0);
        for (seen, doc) in reader.doc_ids_alive().enumerate() {
            if seen.is_multiple_of(CHECK_EVERY) && !carry_on() {
                return Ok(None);
            }
            let segment = segments.ords().first(doc);
            let Some(&(number, count)) = segment.and_then(|at| keep[at as usize]) else {
                continue;
            };
            if kinds.first(doc) == Some(PAGE)
                && places
                    .first(doc)
                    .is_some_and(|place| owc_ranking::segment_of_place(place, count) == number)
            {
                chosen[doc as usize] = true;
                pages += 1;
                words += u64::from(lengths.fieldnorm(doc));
            }
        }
        Ok(Some((chosen, pages, words)))
    }
}

#[derive(Clone, Copy, PartialEq)]
pub struct Match {
    pub score: f64,
    place: u64,
    at: DocAddress,
}

impl Eq for Match {}

impl Ord for Match {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.score
            .total_cmp(&other.score)
            .then_with(|| self.place.cmp(&other.place))
            .then_with(|| self.at.cmp(&other.at))
    }
}

impl PartialOrd for Match {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

pub struct FoundPage {
    pub url: String,
    pub title: Option<String>,
    pub format: Option<String>,
    pub capture_id: [u8; 32],
    pub observed_at: i64,
    pub text: Option<String>,
    pub bytes: usize,
}

pub struct Snippets(SnippetGenerator);

impl Snippets {
    pub fn of(&self, text: &str) -> String {
        let found = self.0.snippet(text);
        let snippet = if found.is_empty() {
            &text[..text.floor_char_boundary(SNIPPET_BYTES)]
        } else {
            found.fragment()
        };
        snippet.split_whitespace().collect::<Vec<_>>().join(" ")
    }
}

pub struct SearchedPages {
    view: TextView,
    readers: Arc<Readers>,
    chosen: Vec<Vec<bool>>,
    pages: u64,
    words: u64,
}

impl fmt::Debug for SearchedPages {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SearchedPages")
            .field("pages", &self.pages)
            .finish_non_exhaustive()
    }
}

fn read<T>(readers: &Readers, work: impl FnOnce() -> tantivy::Result<T>) -> io::Result<T> {
    let result = catch_unwind(AssertUnwindSafe(work))
        .unwrap_or_else(|_| Err(TantivyError::InternalError("it could not be read".into())))
        .map_err(failed);
    if result.is_err() {
        readers.suspect_text();
    }
    result
}

impl SearchedPages {
    pub fn open(
        guard: &ReaderGuard,
        segments: &[(Segment, u32)],
        carry_on: &dyn Fn() -> bool,
    ) -> io::Result<Self> {
        let readers = guard.readers();
        let view = guard.text().map_err(io::Error::other)?;
        let wanted: HashMap<String, (u32, u32)> = segments
            .iter()
            .filter_map(|(segment, count)| {
                let (_, number) = owc_ranking::split_segment_key(&segment.site)?;
                Some((segment.to_string(), (number, *count)))
            })
            .collect();
        let mut chosen = Vec::new();
        let (mut pages, mut words) = (0, 0);
        let finished = read(readers, || {
            view.verify()?;
            for reader in view.searcher.segment_readers() {
                let Some((some, more_pages, more_words)) =
                    view.choose(reader, &wanted, carry_on)?
                else {
                    return Ok(false);
                };
                chosen.push(some);
                pages += more_pages;
                words += more_words;
            }
            Ok(true)
        })?;
        if !finished {
            return Err(stopped());
        }
        Ok(Self {
            view,
            readers: readers.clone(),
            chosen,
            pages,
            words,
        })
    }

    pub fn count(&self, search: &Search, carry_on: &dyn Fn() -> bool) -> io::Result<WordCounts> {
        let mut pages_with = vec![0; search.words.len()];
        let finished = read(&self.readers, || {
            for (reader, chosen) in self.readers_of_pages() {
                let index = reader.inverted_index(self.view.fields.text)?;
                for (word, pages) in search.words.iter().zip(&mut pages_with) {
                    if !carry_on() {
                        return Ok(false);
                    }
                    let Some(mut found) =
                        index.read_postings(&self.term(word), IndexRecordOption::Basic)?
                    else {
                        continue;
                    };
                    let mut doc = found.doc();
                    let mut seen = 0usize;
                    while doc != TERMINATED {
                        if seen.is_multiple_of(CHECK_EVERY) && !carry_on() {
                            return Ok(false);
                        }
                        seen += 1;
                        *pages += u64::from(chosen[doc as usize]);
                        doc = found.advance();
                    }
                }
            }
            Ok(true)
        })?;
        if !finished {
            return Err(stopped());
        }
        Ok(WordCounts {
            pages: self.pages,
            words: self.words,
            pages_with,
        })
    }

    pub fn bytes(&self) -> usize {
        self.chosen.iter().map(Vec::len).sum()
    }

    fn readers_of_pages(&self) -> impl Iterator<Item = (&SegmentReader, &Vec<bool>)> {
        self.view
            .searcher
            .segment_readers()
            .iter()
            .zip(&self.chosen)
    }

    fn term(&self, word: &str) -> Term {
        Term::from_field_text(self.view.fields.text, word)
    }

    fn weights(
        &self,
        search: &Search,
        counts: &WordCounts,
    ) -> tantivy::Result<Vec<Box<dyn Weight>>> {
        let counted = Counted {
            counts,
            words: &search.words,
        };
        let scoring =
            EnableScoring::enabled_from_statistics_provider(&counted, &self.view.searcher);
        search
            .phrases
            .iter()
            .map(|phrase| match phrase.as_slice() {
                [(_, word)] => {
                    TermQuery::new(self.term(word), IndexRecordOption::WithFreqs).weight(scoring)
                }
                words => PhraseQuery::new_with_offset(
                    words
                        .iter()
                        .map(|(at, word)| (*at, self.term(word)))
                        .collect(),
                )
                .weight(scoring),
            })
            .collect()
    }

    pub fn best(
        &self,
        search: &Search,
        counts: &WordCounts,
        most: Option<usize>,
        mut carry_on: impl FnMut(usize) -> bool,
    ) -> io::Result<Vec<Match>> {
        let most = most.unwrap_or(usize::MAX);
        if most == 0 {
            return Ok(Vec::new());
        }
        let mut best: BinaryHeap<Reverse<Match>> = BinaryHeap::new();
        let finished = read(&self.readers, || {
            let weights = self.weights(search, counts)?;
            for (ordinal, (reader, chosen)) in (0..).zip(self.readers_of_pages()) {
                let places = reader.fast_fields().u64("place")?;
                let mut scorers = weights
                    .iter()
                    .map(|weight| weight.scorer(reader, 1.0))
                    .collect::<tantivy::Result<Vec<_>>>()?;
                let finished = each_common(&mut scorers, |doc, scorers| {
                    let Some(doc) = doc else {
                        let most_held = best.capacity().max(best.len() + CHECK_EVERY);
                        return carry_on(most_held * size_of::<Match>());
                    };
                    if !chosen[doc as usize] {
                        return true;
                    }
                    let sum: f64 = scorers.iter_mut().map(|s| f64::from(s.score())).sum();
                    let place = places.first(doc).unwrap_or(0);
                    let found = Match {
                        score: with_place(sum, place),
                        place,
                        at: DocAddress::new(ordinal, doc),
                    };
                    if best.len() < most {
                        best.push(Reverse(found));
                    } else if best.peek().is_some_and(|worst| found > worst.0) {
                        best.pop();
                        best.push(Reverse(found));
                    }
                    true
                });
                if !finished {
                    return Ok(false);
                }
            }
            Ok(true)
        })?;
        if !finished {
            return Err(stopped());
        }
        let mut best: Vec<Match> = best.into_iter().map(|found| found.0).collect();
        best.sort_unstable_by(|a, b| b.cmp(a));
        Ok(best)
    }

    pub fn page(&self, found: Match, with_text: bool) -> io::Result<FoundPage> {
        let fields = self.view.fields;
        let page: TantivyDocument = read(&self.readers, || self.view.searcher.doc(found.at))?;
        let text = |field| Some(page.get_first(field)?.as_str()?.to_owned());
        let read = || {
            Some(FoundPage {
                url: text(fields.url)?,
                title: text(fields.title),
                format: text(fields.format),
                capture_id: page
                    .get_first(fields.capture_id)?
                    .as_bytes()?
                    .try_into()
                    .ok()?,
                observed_at: page.get_first(fields.observed_at)?.as_i64()?,
                text: with_text.then(|| text(fields.visible)).flatten(),
                bytes: page
                    .field_values()
                    .filter_map(|(_, value)| Some(value.as_str()?.len()))
                    .sum(),
            })
        };
        read().ok_or_else(|| {
            self.readers.suspect_text();
            damage("the text index has a damaged page".into())
        })
    }

    pub fn snippets(&self, search: &Search, counts: &WordCounts) -> Snippets {
        let rarity = search
            .words
            .iter()
            .zip(&counts.pages_with)
            .map(|(word, &pages)| (word.clone(), 1.0 / (1.0 + pages as f32)))
            .collect();
        Snippets(SnippetGenerator::new(
            rarity,
            TextAnalyzer::from(Words),
            self.view.fields.text,
            SNIPPET_BYTES,
        ))
    }
}

fn with_place(score: f64, place: u64) -> f64 {
    let score = f64::from(score as f32).to_bits();
    f64::from_bits(score | (place >> (u64::BITS - PLACE_BITS)))
}

fn each_common(
    scorers: &mut [Box<dyn Scorer>],
    mut each: impl FnMut(Option<DocId>, &mut [Box<dyn Scorer>]) -> bool,
) -> bool {
    let mut rarest: Vec<usize> = (0..scorers.len()).collect();
    rarest.sort_by_key(|&at| scorers[at].cost());
    let mut doc = scorers[rarest[0]].doc();
    let mut steps = 0usize;
    'docs: while doc != TERMINATED {
        if steps.is_multiple_of(CHECK_EVERY) && !each(None, scorers) {
            return false;
        }
        steps += 1;
        for &at in &rarest {
            let scorer = &mut scorers[at];
            let reached = if scorer.doc() < doc {
                scorer.seek(doc)
            } else {
                scorer.doc()
            };
            if reached != doc {
                doc = reached;
                continue 'docs;
            }
        }
        if !each(Some(doc), scorers) {
            return false;
        }
        doc = scorers[rarest[0]].advance();
    }
    true
}

impl Readers {
    pub fn check_text(&self) -> Result<(), String> {
        let view = match self.open_text() {
            Some(view) => view?,
            None => return Ok(()),
        };
        read(self, || view.check()).map_err(|error| error.to_string())
    }
}

impl ReaderGuard {
    pub fn text_processed(&self, segment: &Segment) -> Result<u64, String> {
        Ok(self.text()?.processed.get(segment).copied().unwrap_or(0))
    }
}

#[cfg(test)]
mod tests;
