use std::collections::VecDeque;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use crate::archive::{Bodies, Records};
use crate::part::Part;
use crate::rows_folder::{
    FORMATS, RowsBatches, RowsTable, damage, documents_schema, first_header, read_rows_batches,
};
use crate::segment::{Archive, hex, segment_name};
use crate::snapshot::{Open, Sealed, SealedRows};
use crate::store::Stored;
use arrow_array::{Array, ArrayRef, RecordBatch, StringArray};
use arrow_schema::SchemaRef;
use owc_parse::{Format, characters};

const MAX_DOCUMENT_BATCH_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Debug)]
pub enum DocumentsOf {
    Sealed(Sealed),
    Open(Open),
}

struct Folders {
    left: VecDeque<PathBuf>,
    projection: Option<Vec<usize>>,
    batch_size: usize,
    current: Option<RowsBatches>,
}

impl Iterator for Folders {
    type Item = io::Result<RecordBatch>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(batches) = &mut self.current {
                match batches.next() {
                    Some(batch) => return Some(batch),
                    None => self.current = None,
                }
            }
            let folder = self.left.pop_front()?;
            match read_rows_batches(
                &folder,
                RowsTable::Documents,
                self.projection.as_deref(),
                self.batch_size,
            ) {
                Ok(batches) => self.current = Some(batches),
                Err(error) => {
                    self.left.clear();
                    return Some(Err(error));
                }
            }
        }
    }
}

struct DocumentCursor {
    batches: Folders,
    current: Option<(RecordBatch, usize)>,
}

impl DocumentCursor {
    fn next_row(&mut self) -> io::Result<Option<(String, Option<String>)>> {
        loop {
            if let Some((batch, at)) = &mut self.current {
                if *at < batch.num_rows() {
                    let column = |index: usize| {
                        batch
                            .column(index)
                            .as_any()
                            .downcast_ref::<StringArray>()
                            .ok_or_else(|| damage("documents.parquet is malformed".to_owned()))
                    };
                    let ids = column(0)?;
                    let errors = column(1)?;
                    if !ids.is_valid(*at) {
                        return Err(damage("documents.parquet is malformed".to_owned()));
                    }
                    let id = ids.value(*at).to_owned();
                    let error = errors.is_valid(*at).then(|| errors.value(*at).to_owned());
                    *at += 1;
                    return Ok(Some((id, error)));
                }
                self.current = None;
            }
            match self.batches.next() {
                Some(Ok(batch)) => self.current = Some((batch, 0)),
                Some(Err(error)) => return Err(error),
                None => return Ok(None),
            }
        }
    }
}

struct TextBatches {
    label: PathBuf,
    schema: SchemaRef,
    projection: Vec<usize>,
    batch_size: usize,
    source: Records,
    doc_rows: DocumentCursor,
    next_sequence: u64,
    stop_at: u64,
    whole: bool,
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
        let reached = self.next_sequence.checked_sub(1) == Some(self.stop_at);
        let ended = !self.whole || self.source.read()?.is_none();
        if !reached || !ended {
            return Err(damage(format!(
                "{} does not hold the captures its name says",
                self.label.display()
            )));
        }
        if self.doc_rows.next_row()?.is_some() {
            return Err(damage(format!(
                "documents.parquet has more rows than {}",
                self.label.display()
            )));
        }
        Ok(())
    }

    fn next_capture(&mut self) -> io::Result<Option<Stored>> {
        if self.next_sequence > self.stop_at {
            return Ok(None);
        }
        let Some(capture) = self.source.read()? else {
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
            let Some(capture) = self.next_capture()? else {
                self.done = true;
                self.finish()?;
                break;
            };
            let Some(document) = capture.document else {
                continue;
            };
            let format = document_format(capture.record.format.as_deref());
            let content_type = first_header(&capture.record, b"content-type")
                .map(|value| String::from_utf8_lossy(value).into_owned());
            let decoded = characters(&document, format, content_type.as_deref()).text;
            let Some((doc_id, parse_error)) = self.doc_rows.next_row()? else {
                return Err(damage(format!(
                    "documents.parquet has fewer rows than {}",
                    self.label.display()
                )));
            };
            if doc_id != hex(&capture.capture_id) {
                return Err(damage(format!(
                    "documents.parquet does not match {} at capture {}",
                    self.label.display(),
                    capture.sequence
                )));
            }
            text_bytes += decoded.len();
            if need_id {
                ids.push(doc_id);
            }
            texts.push(decoded);
            if need_error {
                errors.push(parse_error);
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
    MetadataOnly(Box<Folders>),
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
    part: &Part,
    of: &DocumentsOf,
    projection: Option<&[usize]>,
    batch_size: usize,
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
    let (folders, stop_at, whole) = match of {
        DocumentsOf::Sealed(Sealed {
            segment,
            rows: SealedRows::Folder(folder),
        }) => {
            let name = segment_name(segment)?;
            (vec![folder.clone()], Some(name.last), Some(name))
        }
        DocumentsOf::Sealed(Sealed {
            rows: SealedRows::Pieces(pieces),
            ..
        })
        | DocumentsOf::Open(Open { pieces, .. }) => (
            pieces.iter().map(|piece| piece.folder.clone()).collect(),
            pieces.last().map(|piece| piece.last),
            None,
        ),
    };
    let Some(stop_at) = stop_at else {
        return Ok(DocumentBatches { kind: Kind::Empty });
    };
    let folders = |projection: Option<Vec<usize>>| Folders {
        left: folders.iter().cloned().collect(),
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
            kind: Kind::MetadataOnly(Box::new(folders(Some(mapped)))),
        });
    }
    let archive = match of {
        DocumentsOf::Sealed(sealed) => Archive::sealed(&sealed.segment)?,
        DocumentsOf::Open(open) => open.archive.clone(),
    };
    let source = Records::open(part, &archive, Bodies::All)?;
    Ok(DocumentBatches {
        kind: Kind::WithText(Box::new(TextBatches {
            label: archive.path,
            schema: projected,
            projection: indices,
            batch_size,
            source,
            doc_rows: DocumentCursor {
                batches: folders(None),
                current: None,
            },
            next_sequence: archive.name.first,
            stop_at,
            whole: whole.is_some(),
            done: false,
        })),
    })
}
