use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use minicbor::bytes::ByteArray;
use minicbor::{Decode, Encode};

use crate::announcement::{Change, MAX_ANNOUNCEMENT_BYTES, SignedAnnouncement};
use crate::keys::sync_dir;
use crate::storage::SHARED_DIR;
use crate::types::{SignedEnvelope, decode_strict, encode_cbor};

pub const ANNOUNCEMENTS_LOG: &str = "announcements.log";
pub const REWRITE_INTERVAL: Duration = Duration::from_secs(60);
const MAX_LOG_ENTRY_BYTES: usize = MAX_ANNOUNCEMENT_BYTES + 1024;
const SPARE_ENTRIES: usize = 1024;
const LENGTH_BYTES: u64 = 4;

#[derive(Encode, Decode)]
#[cbor(map)]
pub(crate) struct Entry {
    #[n(0)]
    pub(crate) peer: ByteArray<32>,
    #[n(1)]
    pub(crate) kept: Option<SignedEnvelope>,
}

#[derive(Clone, Copy)]
struct Saved {
    number: u64,
    offset: u64,
    length: u64,
}

pub struct AnnouncementLog {
    path: PathBuf,
    file: File,
    end: u64,
    torn: bool,
    unsynced_rename: bool,
    entries: usize,
    saved: HashMap<[u8; 32], Saved>,
    rewritten_at: Option<Instant>,
}

fn log_path(dir: &Path) -> PathBuf {
    dir.join(SHARED_DIR).join(ANNOUNCEMENTS_LOG)
}

fn frame(entry: &Entry) -> Vec<u8> {
    let bytes = encode_cbor(entry);
    let mut framed = Vec::with_capacity(bytes.len() + LENGTH_BYTES as usize);
    framed.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    framed.extend_from_slice(&bytes);
    framed
}

fn frame_of(change: &Change) -> Vec<u8> {
    match change {
        Change::Kept { peer, envelope, .. } => frame(&Entry {
            peer: ByteArray::from(*peer),
            kept: Some(envelope.clone()),
        }),
        Change::Forgot(peer) => frame(&Entry {
            peer: ByteArray::from(*peer),
            kept: None,
        }),
    }
}

fn read_body(reader: &mut impl Read) -> Option<Vec<u8>> {
    let mut length = [0u8; LENGTH_BYTES as usize];
    reader.read_exact(&mut length).ok()?;
    let length = u32::from_be_bytes(length) as usize;
    if length > MAX_LOG_ENTRY_BYTES {
        return None;
    }
    let mut bytes = vec![0u8; length];
    reader.read_exact(&mut bytes).ok()?;
    Some(bytes)
}

fn checked(bytes: &[u8]) -> Option<([u8; 32], Option<SignedAnnouncement>)> {
    let entry: Entry = decode_strict(bytes, MAX_LOG_ENTRY_BYTES).ok()?;
    let Some(envelope) = entry.kept else {
        return Some((*entry.peer, None));
    };
    let announcement = SignedAnnouncement::from_envelope(envelope).ok()?;
    (announcement.peer_id() == *entry.peer).then_some((*entry.peer, Some(announcement)))
}

struct Scan {
    saved: HashMap<[u8; 32], Saved>,
    held: HashMap<[u8; 32], SignedAnnouncement>,
    entries: usize,
    end: u64,
    length: u64,
}

fn scan(path: &Path) -> Result<Scan, String> {
    let failed = |error: io::Error| format!("{}: {error}", path.display());
    let mut scan = Scan {
        saved: HashMap::new(),
        held: HashMap::new(),
        entries: 0,
        end: 0,
        length: 0,
    };
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(scan),
        Err(error) => return Err(failed(error)),
    };
    scan.length = file.metadata().map_err(failed)?.len();
    let mut reader = BufReader::new(file);
    while scan.end < scan.length {
        let Some(bytes) = read_body(&mut reader) else {
            break;
        };
        let offset = scan.end;
        let length = LENGTH_BYTES + bytes.len() as u64;
        scan.end += length;
        scan.entries += 1;
        match checked(&bytes) {
            Some((peer, None)) => {
                scan.saved.remove(&peer);
                scan.held.remove(&peer);
            }
            Some((peer, Some(announcement))) => {
                let number = announcement.number();
                if scan
                    .saved
                    .get(&peer)
                    .is_none_or(|saved| saved.number < number)
                {
                    scan.saved.insert(
                        peer,
                        Saved {
                            number,
                            offset,
                            length,
                        },
                    );
                    scan.held.insert(peer, announcement);
                }
            }
            None => {}
        }
    }
    Ok(scan)
}

fn open_append(path: &Path) -> Result<File, String> {
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|error| format!("{}: {error}", path.display()))
}

impl AnnouncementLog {
    pub fn open(dir: &Path) -> Result<(AnnouncementLog, Vec<SignedAnnouncement>), String> {
        let path = log_path(dir);
        let shared = dir.join(SHARED_DIR);
        fs::create_dir_all(&shared).map_err(|error| format!("{}: {error}", shared.display()))?;
        let scan = scan(&path)?;
        let file = open_append(&path)?;
        let mut log = AnnouncementLog {
            path,
            file,
            end: scan.end,
            torn: scan.end < scan.length,
            unsynced_rename: false,
            entries: scan.entries,
            saved: scan.saved,
            rewritten_at: None,
        };
        log.mend()?;
        if log.worth_rewriting() {
            let _ = log.rewrite();
        }
        Ok((log, scan.held.into_values().collect()))
    }

    fn failed(&self, error: io::Error) -> String {
        format!("{}: {error}", self.path.display())
    }

    fn mend(&mut self) -> Result<(), String> {
        if !self.torn {
            return Ok(());
        }
        self.file
            .set_len(self.end)
            .and_then(|()| self.file.sync_data())
            .map_err(|error| self.failed(error))?;
        self.torn = false;
        Ok(())
    }

    fn worth_rewriting(&self) -> bool {
        self.entries > 2 * self.saved.len() + SPARE_ENTRIES
    }

    fn sync_rename(&mut self) -> Result<(), String> {
        if !self.unsynced_rename {
            return Ok(());
        }
        sync_dir(self.path.parent().unwrap_or(Path::new(".")))
            .map_err(|error| self.failed(error))?;
        self.unsynced_rename = false;
        Ok(())
    }

    pub fn write(&mut self, changes: &[Change]) -> Result<(), String> {
        self.sync_rename()?;
        self.mend()?;
        let mut bytes = Vec::new();
        let mut placed = Vec::with_capacity(changes.len());
        for change in changes {
            let framed = frame_of(change);
            placed.push((self.end + bytes.len() as u64, framed.len() as u64));
            bytes.extend_from_slice(&framed);
        }
        let written = self
            .file
            .write_all(&bytes)
            .and_then(|()| self.file.sync_data());
        if let Err(error) = written {
            self.torn = true;
            let _ = self.mend();
            return Err(self.failed(error));
        }
        for (change, (offset, length)) in changes.iter().zip(placed) {
            match change {
                Change::Kept { peer, number, .. } => {
                    if self
                        .saved
                        .get(peer)
                        .is_none_or(|saved| saved.number < *number)
                    {
                        self.saved.insert(
                            *peer,
                            Saved {
                                number: *number,
                                offset,
                                length,
                            },
                        );
                    }
                }
                Change::Forgot(peer) => {
                    self.saved.remove(peer);
                }
            }
        }
        self.end += bytes.len() as u64;
        self.entries += changes.len();
        let rested = self
            .rewritten_at
            .is_none_or(|at| at.elapsed() >= REWRITE_INTERVAL);
        if self.worth_rewriting() && rested {
            self.rewrite()?;
        }
        Ok(())
    }

    fn rewrite(&mut self) -> Result<(), String> {
        let temporary = self.path.with_extension("log.tmp");
        let mut order: Vec<([u8; 32], Saved)> = self
            .saved
            .iter()
            .map(|(peer, saved)| (*peer, *saved))
            .collect();
        order.sort_by_key(|(_, saved)| saved.offset);
        let mut reader = File::open(&self.path).map_err(|error| self.failed(error))?;
        let mut writer =
            BufWriter::new(File::create(&temporary).map_err(|error| self.failed(error))?);
        let mut moved = HashMap::with_capacity(order.len());
        let mut end = 0;
        let mut bytes = Vec::new();
        for (peer, saved) in order {
            bytes.resize(saved.length as usize, 0);
            reader
                .seek(SeekFrom::Start(saved.offset))
                .and_then(|_| reader.read_exact(&mut bytes))
                .and_then(|()| writer.write_all(&bytes))
                .map_err(|error| self.failed(error))?;
            moved.insert(
                peer,
                Saved {
                    offset: end,
                    ..saved
                },
            );
            end += saved.length;
        }
        writer
            .flush()
            .and_then(|()| writer.get_ref().sync_all())
            .map_err(|error| self.failed(error))?;
        let file = open_append(&temporary)?;
        fs::rename(&temporary, &self.path).map_err(|error| self.failed(error))?;
        self.file = file;
        self.saved = moved;
        self.entries = self.saved.len();
        self.end = end;
        self.rewritten_at = Some(Instant::now());
        self.unsynced_rename = true;
        self.sync_rename()
    }

    pub fn entries(&self) -> usize {
        self.entries
    }
}
