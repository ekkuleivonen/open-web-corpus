use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use crate::RowsFile;
use crate::archive::{Bodies, Records};
use crate::chunk::hex;
use crate::rows_folder::{
    FORMATS, RowsBatches, damage, document_content_type, documents_schema, parquet_metadata,
    read_rows_batches,
};
use crate::segment::Segment;
use crate::snapshot::DocumentsOf;
use crate::store::Stored;
use arrow_array::{Array, ArrayRef, RecordBatch, StringArray};
use arrow_schema::SchemaRef;
use owc_parse::{Format, characters};

const MAX_DOCUMENT_BATCH_BYTES: usize = 4 * 1024 * 1024;

struct Files {
    left: VecDeque<RowsFile>,
    projection: Option<Vec<usize>>,
    batch_size: usize,
    current: Option<RowsBatches>,
}

impl Iterator for Files {
    type Item = io::Result<RecordBatch>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(batches) = &mut self.current {
                match batches.next() {
                    Some(batch) => return Some(batch),
                    None => self.current = None,
                }
            }
            let file = self.left.pop_front()?;
            match read_rows_batches(&file, self.projection.as_deref(), self.batch_size) {
                Ok(batches) => self.current = Some(batches),
                Err(error) => {
                    self.left.clear();
                    return Some(Err(error));
                }
            }
        }
    }
}

fn decode_hex_id(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    let (pairs, _) = text.as_bytes().as_chunks::<2>();
    for (slot, pair) in out.iter_mut().zip(pairs) {
        let hi = (pair[0] as char).to_digit(16)?;
        let lo = (pair[1] as char).to_digit(16)?;
        *slot = ((hi << 4) | lo) as u8;
    }
    Some(out)
}

fn file_may_contain_any(file: &RowsFile, wanted: &HashSet<String>) -> io::Result<bool> {
    if wanted.is_empty() {
        return Ok(false);
    }
    let Some(cached) = parquet_metadata(file)? else {
        return Ok(true);
    };
    let Some(column_idx) = cached
        .metadata()
        .file_metadata()
        .schema_descr()
        .columns()
        .iter()
        .position(|c| c.path().parts().len() == 1 && c.path().parts()[0] == "capture_id")
    else {
        return Ok(true);
    };
    let filters = cached.bloom_filters(column_idx)?;
    if filters.is_empty() {
        return Ok(false);
    }
    Ok(filters.iter().any(|filter| match filter {
        Some(bloom) => wanted.iter().any(|id| bloom.check(id.as_str())),
        None => true,
    }))
}

fn document_errors(
    of_files: &[RowsFile],
    batch_size: usize,
    wanted: Option<&HashSet<String>>,
) -> io::Result<HashMap<String, Option<String>>> {
    let mut left = VecDeque::new();
    for file in of_files {
        if let Some(ids) = wanted
            && !file_may_contain_any(file, ids)?
        {
            continue;
        }
        left.push_back(file.clone());
    }
    let batches = Files {
        left,
        projection: None,
        batch_size,
        current: None,
    };
    let mut rows = HashMap::new();
    for batch in batches {
        let batch = batch?;
        let column = |index: usize| {
            batch
                .column(index)
                .as_any()
                .downcast_ref::<StringArray>()
                .ok_or_else(|| damage("the documents table is malformed".to_owned()))
        };
        let ids = column(0)?;
        let errors = column(1)?;
        for at in 0..ids.len() {
            if ids.is_null(at) {
                return Err(damage(
                    "the documents table has missing or repeated ids".to_owned(),
                ));
            }
            let id = ids.value(at);
            if wanted.is_some_and(|set| !set.contains(id)) {
                continue;
            }
            let error = errors.is_valid(at).then(|| errors.value(at).to_owned());
            if rows.insert(id.to_owned(), error).is_some() {
                return Err(damage(
                    "the documents table has missing or repeated ids".to_owned(),
                ));
            }
        }
    }
    Ok(rows)
}

struct TextBatches {
    label: PathBuf,
    schema: SchemaRef,
    projection: Vec<usize>,
    batch_size: usize,
    source: Option<Records>,
    doc_rows: HashMap<String, Option<String>>,
    allow_missing_text: bool,
    skipped: bool,
    missing: Option<std::collections::hash_map::IntoIter<String, Option<String>>>,
    next_sequence: u64,
    stop_at: u64,
    whole: bool,
    filtered: bool,
    done: bool,
}

fn document_format(name: Option<&str>) -> Format {
    FORMATS
        .into_iter()
        .find(|format| Some(format.as_str()) == name)
        .unwrap_or(Format::Unparsed)
}

impl TextBatches {
    fn finish(&mut self) -> io::Result<()> {
        if self.filtered {
            if !self.doc_rows.is_empty() {
                return Err(damage(format!(
                    "the documents table has more rows than {}",
                    self.label.display()
                )));
            }
            return Ok(());
        }
        let reached = self.next_sequence.checked_sub(1) == Some(self.stop_at);
        let ended = !self.whole || self.source.as_mut().unwrap().read()?.is_none();
        if !reached || !ended {
            return Err(damage(format!(
                "{} does not hold the captures its name says",
                self.label.display()
            )));
        }
        if !self.doc_rows.is_empty() {
            return Err(damage(format!(
                "the documents table has more rows than {}",
                self.label.display()
            )));
        }
        Ok(())
    }

    fn next_capture(&mut self) -> io::Result<Option<Stored>> {
        let Some(source) = self.source.as_mut() else {
            self.skipped = true;
            return Ok(None);
        };
        if self.allow_missing_text {
            while self.next_sequence <= self.stop_at {
                self.next_sequence += 1;
                match source.read_available() {
                    Ok(Some(row)) => return Ok(Some(row)),
                    Ok(None) => self.skipped = true,
                    Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                        self.skipped = true;
                        return Ok(None);
                    }
                    Err(error) => return Err(error),
                }
            }
            return Ok(None);
        }
        if self.next_sequence > self.stop_at {
            return Ok(None);
        }
        let Some(capture) = source.read()? else {
            return Ok(None);
        };
        if capture.sequence != self.next_sequence {
            return Err(damage(format!(
                "{} holds capture {} where {} belongs",
                self.label.display(),
                capture.sequence,
                self.next_sequence
            )));
        }
        self.next_sequence += 1;
        Ok(Some(capture))
    }

    fn next_batch(&mut self) -> io::Result<Option<RecordBatch>> {
        if self.done {
            return Ok(None);
        }
        let need_id = self.projection.contains(&0);
        let need_error = self.projection.contains(&2);
        let mut ids = Vec::new();
        let mut texts = Vec::new();
        let mut errors = Vec::new();
        let mut text_bytes = 0usize;
        while texts.len() < self.batch_size && text_bytes < MAX_DOCUMENT_BATCH_BYTES {
            if let Some(missing) = &mut self.missing {
                let Some((id, error)) = missing.next() else {
                    self.done = true;
                    break;
                };
                if need_id {
                    ids.push(id);
                }
                if need_error {
                    errors.push(error);
                }
                texts.push(None);
                continue;
            }
            if self.filtered && self.doc_rows.is_empty() {
                self.done = true;
                break;
            }
            let Some(capture) = self.next_capture()? else {
                if self.skipped {
                    self.missing = Some(std::mem::take(&mut self.doc_rows).into_iter());
                    continue;
                }
                self.done = true;
                self.finish()?;
                break;
            };
            let Some(document) = capture.document else {
                continue;
            };
            let format = document_format(capture.record.format.as_deref());
            let content_type = document_content_type(&capture.record);
            let decoded = characters(&document, format, content_type.as_deref()).text;
            let doc_id = hex(&capture.capture_id);
            let Some(parse_error) = self.doc_rows.remove(&doc_id) else {
                return Err(damage(format!(
                    "the documents table does not match {} at capture {}",
                    self.label.display(),
                    capture.sequence
                )));
            };
            text_bytes += decoded.len();
            if need_id {
                ids.push(doc_id);
            }
            texts.push(Some(decoded));
            if need_error {
                errors.push(parse_error);
            }
            if self.filtered && self.doc_rows.is_empty() {
                self.done = true;
                break;
            }
        }
        if texts.is_empty() {
            return Ok(None);
        }
        let id_array: Option<ArrayRef> = need_id.then(|| Arc::new(StringArray::from(ids)) as _);
        let text_array: ArrayRef = Arc::new(StringArray::from(texts));
        let error_array: Option<ArrayRef> =
            need_error.then(|| Arc::new(StringArray::from(errors)) as _);
        let columns = self
            .projection
            .iter()
            .map(|&index| match index {
                0 => Arc::clone(id_array.as_ref().expect("id column built")),
                1 => Arc::clone(&text_array),
                2 => Arc::clone(error_array.as_ref().expect("parse_error column built")),
                _ => unreachable!("projected column index validated against documents schema"),
            })
            .collect();
        RecordBatch::try_new(Arc::clone(&self.schema), columns)
            .map(Some)
            .map_err(io::Error::other)
    }
}

enum Kind {
    Empty,
    MetadataOnly(Box<Files>),
    WithText(Box<TextBatches>),
}

pub struct DocumentBatches {
    kind: Kind,
}

impl Iterator for DocumentBatches {
    type Item = io::Result<RecordBatch>;

    fn next(&mut self) -> Option<Self::Item> {
        match &mut self.kind {
            Kind::Empty => None,
            Kind::MetadataOnly(batches) => batches.next(),
            Kind::WithText(batches) => match batches.next_batch() {
                Ok(Some(batch)) => Some(Ok(batch)),
                Ok(None) => None,
                Err(error) => {
                    batches.done = true;
                    Some(Err(error))
                }
            },
        }
    }
}

pub fn read_document_batches(
    segment: &Segment,
    of: &DocumentsOf,
    projection: Option<&[usize]>,
    batch_size: usize,
) -> io::Result<DocumentBatches> {
    read_document_batches_filtered(segment, of, projection, batch_size, None)
}

pub fn read_document_batches_filtered(
    segment: &Segment,
    of: &DocumentsOf,
    projection: Option<&[usize]>,
    batch_size: usize,
    wanted_ids: Option<&HashSet<String>>,
) -> io::Result<DocumentBatches> {
    let batch_size = batch_size.max(1);
    let indices: Vec<usize> = match projection {
        Some(indices) => indices.to_vec(),
        None => vec![0, 1, 2],
    };
    let projected = Arc::new(
        documents_schema()
            .project(&indices)
            .map_err(io::Error::other)?,
    );
    if of.files.is_empty() {
        return Ok(DocumentBatches { kind: Kind::Empty });
    }
    let files = |projection: Option<Vec<usize>>| Files {
        left: of.files.iter().cloned().collect(),
        projection,
        batch_size,
        current: None,
    };
    if !indices.contains(&1) {
        let mapped: Vec<usize> = indices
            .iter()
            .map(|&index| match index {
                0 => 0,
                2 => 1,
                _ => unreachable!("index 1 excluded and schema validated"),
            })
            .collect();
        return Ok(DocumentBatches {
            kind: Kind::MetadataOnly(Box::new(files(Some(mapped)))),
        });
    }
    let archive = &of.archive;
    let doc_rows = document_errors(&of.files, batch_size, wanted_ids)?;
    if wanted_ids.is_some() && doc_rows.is_empty() {
        return Ok(DocumentBatches { kind: Kind::Empty });
    }
    let source = if wanted_ids.is_some() {
        let wanted_bytes: HashSet<[u8; 32]> =
            doc_rows.keys().filter_map(|id| decode_hex_id(id)).collect();
        Records::open_only(segment, archive, wanted_bytes)
    } else {
        Records::open(segment, archive, Bodies::All)
    };
    let source = match source {
        Ok(records) => Some(records),
        Err(error) if of.allow_missing_text && error.kind() == io::ErrorKind::InvalidData => None,
        Err(error) => return Err(error),
    };
    Ok(DocumentBatches {
        kind: Kind::WithText(Box::new(TextBatches {
            label: archive.path.clone(),
            schema: projected,
            projection: indices,
            batch_size,
            source,
            doc_rows,
            allow_missing_text: of.allow_missing_text,
            skipped: false,
            missing: None,
            next_sequence: archive.name.first,
            stop_at: of.through,
            whole: of.ready(),
            filtered: wanted_ids.is_some(),
            done: false,
        })),
    })
}
