use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::fmt;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use tantivy::directory::error::OpenReadError;
use tantivy::query::{
    Bm25StatisticsProvider, EnableScoring, PhraseQuery, Query, Scorer, TermQuery, Weight,
};
use tantivy::schema::{Field, IndexRecordOption, Value};
use tantivy::snippet::SnippetGenerator;
use tantivy::tokenizer::TextAnalyzer;
use tantivy::{
    DocAddress, DocId, DocSet, Searcher, SegmentReader, TERMINATED, TantivyDocument, Term,
};

use crate::readers::Readers;
use crate::rows_folder::damage;
use crate::segment::Segment;
use crate::text::{Fields, PAGE, failed};
use crate::words::{Words, asked};

const SNIPPET_BYTES: usize = 200;
const PLACE_BITS: u32 = 29;

pub struct Search {
    phrases: Vec<Vec<(usize, String)>>,
    words: Vec<String>,
}

impl Search {
    pub fn parse(text: &str) -> Option<Search> {
        let mut phrases: Vec<Vec<(usize, String)>> = Vec::new();
        let mut rest = text.trim_start();
        while !rest.is_empty() {
            let (phrase, after) = match rest.strip_prefix('"') {
                Some(quoted) => quoted.split_once('"').unwrap_or((quoted, "")),
                None => rest.split_once(char::is_whitespace).unwrap_or((rest, "")),
            };
            let phrase = asked(phrase);
            if !phrase.is_empty() && !phrases.contains(&phrase) {
                phrases.push(phrase);
            }
            rest = after.trim_start();
        }
        let mut words: Vec<String> = Vec::new();
        for (_, word) in phrases.iter().flatten() {
            if !words.contains(word) {
                words.push(word.clone());
            }
        }
        (!words.is_empty()).then_some(Search { phrases, words })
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
    ) -> Self {
        Self {
            searcher,
            fields,
            processed: Arc::new(processed),
        }
    }

    fn check(&self) -> tantivy::Result<()> {
        let index = self.searcher.index();
        let files = index.directory().list_managed_files();
        for reader in self.searcher.segment_readers() {
            let id = reader.segment_id();
            let deletions = reader
                .delete_opstamp()
                .map(|at| format!("{}.{at}.del", id.uuid_string()));
            for path in &files {
                let name = path.to_string_lossy();
                let used = if name.ends_with(".del") {
                    deletions.as_deref() == Some(&*name)
                } else {
                    name.starts_with(&id.uuid_string())
                };
                if !used {
                    continue;
                }
                let sound = match index.directory().validate_checksum(path) {
                    Err(OpenReadError::FileDoesNotExist(_)) => {
                        let metas = index.load_metas()?.segments;
                        !metas.iter().any(|meta| {
                            meta.id() == id && meta.delete_opstamp() == reader.delete_opstamp()
                        })
                    }
                    result => result?,
                };
                if !sound {
                    return Err(tantivy::TantivyError::InternalError(format!(
                        "{name} is missing or does not match its checksum"
                    )));
                }
            }
        }
        Ok(())
    }

    fn choose(
        &self,
        reader: &SegmentReader,
        wanted: &HashMap<String, (u32, u32)>,
    ) -> tantivy::Result<(Vec<bool>, u64, u64)> {
        let mut chosen = vec![false; reader.max_doc() as usize];
        let fast = reader.fast_fields();
        let Some(segments) = fast.str("segment")? else {
            return Ok((chosen, 0, 0));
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
        for doc in reader.doc_ids_alive() {
            let segment = segments.ords().first(doc);
            let Some(&(number, count)) = segment.and_then(|at| keep[at as usize]) else {
                continue;
            };
            if kinds.first(doc) == Some(PAGE)
                && (count <= 1
                    || places
                        .first(doc)
                        .is_some_and(|place| owc_ranking::segment_of_place(place, count) == number))
            {
                chosen[doc as usize] = true;
                pages += 1;
                words += u64::from(lengths.fieldnorm(doc));
            }
        }
        Ok((chosen, pages, words))
    }
}

#[derive(Clone, Copy, PartialEq)]
pub struct Match {
    pub score: f64,
    at: DocAddress,
}

impl Eq for Match {}

impl Ord for Match {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.score
            .total_cmp(&other.score)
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
    pub capture_id: [u8; 32],
    pub observed_at: i64,
    pub text: Option<String>,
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
        .unwrap_or_else(|_| {
            Err(tantivy::TantivyError::InternalError(
                "it could not be read".into(),
            ))
        })
        .map_err(failed);
    if result.is_err() {
        readers.suspect_text();
    }
    result
}

impl SearchedPages {
    pub fn open(readers: &Arc<Readers>, segments: &[(Segment, u32)]) -> io::Result<Self> {
        let view = readers.text().map_err(io::Error::other)?;
        let wanted: HashMap<String, (u32, u32)> = segments
            .iter()
            .filter_map(|(segment, count)| {
                let (_, number) = owc_ranking::split_segment_key(&segment.site)?;
                Some((segment.to_string(), (number, *count)))
            })
            .collect();
        let mut chosen = Vec::new();
        let (mut pages, mut words) = (0, 0);
        read(readers, || {
            for reader in view.searcher.segment_readers() {
                let (some, more_pages, more_words) = view.choose(reader, &wanted)?;
                chosen.push(some);
                pages += more_pages;
                words += more_words;
            }
            Ok(())
        })?;
        Ok(Self {
            view,
            readers: readers.clone(),
            chosen,
            pages,
            words,
        })
    }

    pub fn count(&self, search: &Search) -> io::Result<WordCounts> {
        let mut pages_with = vec![0; search.words.len()];
        read(&self.readers, || {
            for (reader, chosen) in self.readers_of_pages() {
                let index = reader.inverted_index(self.view.fields.text)?;
                for (word, pages) in search.words.iter().zip(&mut pages_with) {
                    let Some(mut found) =
                        index.read_postings(&self.term(word), IndexRecordOption::Basic)?
                    else {
                        continue;
                    };
                    let mut doc = found.doc();
                    while doc != TERMINATED {
                        *pages += u64::from(chosen[doc as usize]);
                        doc = found.advance();
                    }
                }
            }
            Ok(())
        })?;
        Ok(WordCounts {
            pages: self.pages,
            words: self.words,
            pages_with,
        })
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
    ) -> io::Result<Vec<Match>> {
        let most = most.unwrap_or(usize::MAX);
        if most == 0 {
            return Ok(Vec::new());
        }
        let mut best: BinaryHeap<Reverse<Match>> = BinaryHeap::new();
        read(&self.readers, || {
            let weights = self.weights(search, counts)?;
            for (ordinal, (reader, chosen)) in (0..).zip(self.readers_of_pages()) {
                let places = reader.fast_fields().u64("place")?;
                let mut scorers = weights
                    .iter()
                    .map(|weight| weight.scorer(reader, 1.0))
                    .collect::<tantivy::Result<Vec<_>>>()?;
                each_common(&mut scorers, |doc, scorers| {
                    if !chosen[doc as usize] {
                        return;
                    }
                    let sum: f64 = scorers.iter_mut().map(|s| f64::from(s.score())).sum();
                    let found = Match {
                        score: with_place(sum, places.first(doc).unwrap_or(0)),
                        at: DocAddress::new(ordinal, doc),
                    };
                    if best.len() < most {
                        best.push(Reverse(found));
                    } else if best.peek().is_some_and(|worst| found > worst.0) {
                        best.pop();
                        best.push(Reverse(found));
                    }
                });
            }
            Ok(())
        })?;
        let mut best: Vec<Match> = best.into_iter().map(|found| found.0).collect();
        best.sort_unstable_by(|a, b| b.cmp(a));
        Ok(best)
    }

    pub fn page(&self, found: Match) -> io::Result<FoundPage> {
        let fields = self.view.fields;
        let page: TantivyDocument = read(&self.readers, || self.view.searcher.doc(found.at))?;
        let text = |field| Some(page.get_first(field)?.as_str()?.to_owned());
        let read = || {
            Some(FoundPage {
                url: text(fields.url)?,
                title: text(fields.title),
                capture_id: page
                    .get_first(fields.capture_id)?
                    .as_bytes()?
                    .try_into()
                    .ok()?,
                observed_at: page.get_first(fields.observed_at)?.as_i64()?,
                text: text(fields.visible),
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
    mut each: impl FnMut(DocId, &mut [Box<dyn Scorer>]),
) {
    let mut rarest: Vec<usize> = (0..scorers.len()).collect();
    rarest.sort_by_key(|&at| scorers[at].cost());
    let mut doc = scorers[rarest[0]].doc();
    'docs: while doc != TERMINATED {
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
        each(doc, scorers);
        doc = scorers[rarest[0]].advance();
    }
}

impl Readers {
    pub fn check_text(&self) -> Result<(), String> {
        let Some(view) = self.open_text()? else {
            return Ok(());
        };
        read(self, || view.check()).map_err(|error| error.to_string())
    }

    pub fn text_processed(&self, segment: &Segment) -> Result<u64, String> {
        Ok(self.text()?.processed.get(segment).copied().unwrap_or(0))
    }
}

#[cfg(test)]
mod tests;
