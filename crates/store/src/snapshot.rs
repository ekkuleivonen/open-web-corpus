use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use owc_parse::PARSER_VERSION;

use crate::part::Part;
use crate::rows_folder::{is_complete, rows_folder};
use crate::segment::{Archive, archives_in};
use crate::store::parts_on_disk;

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
    pub archive: Archive,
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
        let archives = archives_in(&part_dir)?;
        let pieces = pieces_in(&part_dir)?;
        let mut sealed = Vec::new();
        let mut open = Vec::new();
        for archive in archives {
            let run = || run_from(&pieces, archive.name.first, archive.name.last + 1);
            if archive.length.is_some() {
                open.push(Open {
                    pieces: run(),
                    archive,
                });
            } else {
                let rows = match rows_folder(&archive.path) {
                    Some(folder) => SealedRows::Folder(folder),
                    None => SealedRows::Pieces(run()),
                };
                sealed.push(Sealed {
                    segment: archive.path,
                    rows,
                });
            }
        }
        parts.push(PartFiles { part, sealed, open });
    }
    Ok(parts)
}
