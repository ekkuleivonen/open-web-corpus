use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use owc_parse::PARSER_VERSION;

use crate::open::{Ending, OpenReader};
use crate::part::Part;
use crate::rows_folder::{is_complete, rows_folder};
use crate::segment::segments_in;
use crate::store::{
    Stored, carries_through, check_row, corrupt, live_open_files, open_file_first, parts_on_disk,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Piece {
    pub folder: PathBuf,
    pub first: u64,
    pub last: u64,
}

pub(crate) fn piece_name(first: u64, last: u64) -> String {
    format!("rows-v{PARSER_VERSION}-piece-{first:020}-{last:020}")
}

fn piece_of(path: &Path) -> Option<Piece> {
    let rest = path
        .file_name()?
        .to_str()?
        .strip_prefix(&format!("rows-v{PARSER_VERSION}-piece-"))?;
    let (first, last) = rest.split_once('-')?;
    Some(Piece {
        folder: path.to_owned(),
        first: first.parse().ok()?,
        last: last.parse().ok()?,
    })
}

pub(crate) fn pieces_in(dir: &Path) -> io::Result<Vec<Piece>> {
    let mut found: Vec<Piece> = fs::read_dir(dir)?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter_map(|path| piece_of(&path))
        .filter(|piece| piece.first <= piece.last && is_complete(&piece.folder))
        .collect();
    found.sort_by_key(|piece| piece.first);
    Ok(found)
}

pub(crate) fn run_from(pieces: &[Piece], first: u64, before: u64) -> Vec<Piece> {
    let mut run = Vec::new();
    let mut next = first;
    for piece in pieces {
        if piece.first == next && piece.last < before {
            next = piece.last + 1;
            run.push(piece.clone());
        }
    }
    run
}

#[derive(Clone, Debug)]
pub enum SealedRows {
    Folder(PathBuf),
    Pieces(Vec<Piece>),
}

#[derive(Clone, Debug)]
pub struct Sealed {
    pub segment: PathBuf,
    pub rows: SealedRows,
}

#[derive(Clone, Debug)]
pub struct Open {
    pub path: PathBuf,
    pub length: u64,
    pub pieces: Vec<Piece>,
}

#[derive(Clone, Debug)]
pub struct PartFiles {
    pub part: Part,
    pub sealed: Vec<Sealed>,
    pub open: Vec<Open>,
}

pub fn snapshot(dir: &Path) -> io::Result<Vec<PartFiles>> {
    let mut parts = Vec::new();
    for part in parts_on_disk(dir)? {
        let part_dir = dir.join("parts").join(part.dir());
        let segments = segments_in(&part_dir)?;
        let pieces = pieces_in(&part_dir)?;
        let sealed_through = segments.last().map_or(0, |(name, _)| name.last);
        let open_paths = live_open_files(&part_dir, sealed_through)?;
        let mut open = Vec::new();
        for (at, path) in open_paths.iter().enumerate() {
            let first = open_file_first(path).unwrap_or(u64::MAX);
            let before = open_paths
                .get(at + 1)
                .and_then(|next| open_file_first(next))
                .unwrap_or(u64::MAX);
            open.push(Open {
                path: path.clone(),
                length: fs::metadata(path)?.len(),
                pieces: run_from(&pieces, first, before),
            });
        }
        let sealed = segments
            .into_iter()
            .map(|(name, segment)| {
                let rows = match rows_folder(&segment) {
                    Some(folder) => SealedRows::Folder(folder),
                    None => SealedRows::Pieces(run_from(&pieces, name.first, name.last + 1)),
                };
                Sealed { segment, rows }
            })
            .collect();
        parts.push(PartFiles { part, sealed, open });
    }
    Ok(parts)
}

pub struct OpenRecords {
    part: Part,
    path: PathBuf,
    reader: OpenReader,
    next: u64,
    carried: u64,
    with_documents: bool,
}

impl OpenRecords {
    pub fn open(
        part: &Part,
        path: &Path,
        limit: Option<u64>,
        with_documents: bool,
    ) -> io::Result<OpenRecords> {
        let next = open_file_first(path)
            .ok_or_else(|| corrupt(format!("{} is not an open file's name", path.display())))?;
        Ok(OpenRecords {
            part: part.clone(),
            path: path.to_owned(),
            reader: OpenReader::open(path, limit, with_documents)?,
            next,
            carried: carries_through(path)?,
            with_documents,
        })
    }

    pub fn resume_at(&mut self, offset: u64, next: u64) {
        self.reader.resume_at(offset);
        self.next = next;
    }

    pub fn offset(&self) -> u64 {
        self.reader.offset()
    }

    pub fn is_whole(&self) -> bool {
        matches!(self.reader.ending(), Some(Ending::Whole | Ending::Finished))
    }

    pub fn next_message(&mut self) -> io::Result<Option<Vec<Stored>>> {
        let Some(rows) = self.reader.next_rows()? else {
            if let Some(Ending::Damaged(what)) = self.reader.ending() {
                return Err(corrupt(format!("{}: {what}", self.path.display())));
            }
            if self.next <= self.carried {
                return Err(corrupt(format!(
                    "{} was written whole through capture {} but reads only to capture {}",
                    self.path.display(),
                    self.carried,
                    self.next - 1
                )));
            }
            return Ok(None);
        };
        rows.into_iter()
            .map(|row| {
                let record =
                    check_row(&row, &self.part, self.next, self.with_documents).map_err(corrupt)?;
                self.next += 1;
                Ok(Stored {
                    sequence: row.sequence,
                    capture_id: row.capture_id,
                    record,
                    document: row.document,
                })
            })
            .collect::<io::Result<Vec<Stored>>>()
            .map(Some)
    }
}
