use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use minicbor::bytes::ByteArray;
use minicbor::{Decode, Encode};

use crate::announcement::{Change, MAX_ANNOUNCEMENT_BYTES};
use crate::keys::sync_dir;
use crate::storage::SHARED_DIR;
use crate::types::{SignedEnvelope, decode_strict, encode_cbor};

pub const ANNOUNCEMENTS_LOG: &str = "announcements.log";
const MAX_LOG_ENTRY_BYTES: usize = MAX_ANNOUNCEMENT_BYTES + 1024;
const SPARE_ENTRIES: usize = 1024;

#[derive(Encode, Decode)]
#[cbor(map)]
struct Entry {
    #[n(0)]
    peer: ByteArray<32>,
    #[n(1)]
    kept: Option<SignedEnvelope>,
}

impl Entry {
    fn of(change: &Change) -> Entry {
        match change {
            Change::Kept { peer, envelope } => Entry {
                peer: ByteArray::from(*peer),
                kept: Some(envelope.clone()),
            },
            Change::Forgot(peer) => Entry {
                peer: ByteArray::from(*peer),
                kept: None,
            },
        }
    }
}

fn log_path(dir: &Path) -> PathBuf {
    dir.join(SHARED_DIR).join(ANNOUNCEMENTS_LOG)
}

fn read_entry(reader: &mut impl Read) -> Option<Entry> {
    let mut length = [0u8; 4];
    reader.read_exact(&mut length).ok()?;
    let length = u32::from_be_bytes(length) as usize;
    if length > MAX_LOG_ENTRY_BYTES {
        return None;
    }
    let mut bytes = vec![0u8; length];
    reader.read_exact(&mut bytes).ok()?;
    decode_strict(&bytes, MAX_LOG_ENTRY_BYTES).ok()
}

fn write_entry(writer: &mut impl Write, entry: &Entry) -> io::Result<()> {
    let bytes = encode_cbor(entry);
    writer.write_all(&(bytes.len() as u32).to_be_bytes())?;
    writer.write_all(&bytes)
}

fn open_reader(path: &Path) -> Result<Option<BufReader<File>>, String> {
    match File::open(path) {
        Ok(file) => Ok(Some(BufReader::new(file))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

pub fn load_announcements(dir: &Path) -> Result<Vec<SignedEnvelope>, String> {
    let path = log_path(dir);
    let Some(mut reader) = open_reader(&path)? else {
        return Ok(Vec::new());
    };
    let mut newest: HashMap<[u8; 32], SignedEnvelope> = HashMap::new();
    while let Some(entry) = read_entry(&mut reader) {
        match entry.kept {
            Some(envelope) => newest.insert(*entry.peer, envelope),
            None => newest.remove(&*entry.peer),
        };
    }
    Ok(newest.into_values().collect())
}

pub struct AnnouncementLog {
    path: PathBuf,
    file: BufWriter<File>,
    entries: usize,
    live: HashSet<[u8; 32]>,
}

impl AnnouncementLog {
    pub fn open(dir: &Path) -> Result<AnnouncementLog, String> {
        let path = log_path(dir);
        let shared = dir.join(SHARED_DIR);
        fs::create_dir_all(&shared).map_err(|error| format!("{}: {error}", shared.display()))?;
        let live = compact(&path)?;
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        file.seek(SeekFrom::End(0))
            .map_err(|error| format!("{}: {error}", path.display()))?;
        Ok(AnnouncementLog {
            path,
            file: BufWriter::new(file),
            entries: live.len(),
            live,
        })
    }

    pub fn write(&mut self, changes: &[Change]) -> Result<(), String> {
        let failed = |error: io::Error| format!("{}: {error}", self.path.display());
        for change in changes {
            write_entry(&mut self.file, &Entry::of(change)).map_err(failed)?;
            match change {
                Change::Kept { peer, .. } => self.live.insert(*peer),
                Change::Forgot(peer) => self.live.remove(peer),
            };
        }
        self.file.flush().map_err(failed)?;
        self.file.get_ref().sync_data().map_err(failed)?;
        self.entries += changes.len();
        if self.entries > 2 * self.live.len() + SPARE_ENTRIES {
            self.live = compact(&self.path)?;
            self.entries = self.live.len();
            let file = OpenOptions::new()
                .append(true)
                .open(&self.path)
                .map_err(|error| format!("{}: {error}", self.path.display()))?;
            self.file = BufWriter::new(file);
        }
        Ok(())
    }

    pub fn entries(&self) -> usize {
        self.entries
    }
}

fn compact(path: &Path) -> Result<HashSet<[u8; 32]>, String> {
    let failed = |error: io::Error| format!("{}: {error}", path.display());
    let Some(mut reader) = open_reader(path)? else {
        return Ok(HashSet::new());
    };
    let mut last: HashMap<[u8; 32], (usize, bool)> = HashMap::new();
    let mut index = 0;
    while let Some(entry) = read_entry(&mut reader) {
        last.insert(*entry.peer, (index, entry.kept.is_some()));
        index += 1;
    }
    let keep: HashSet<usize> = last
        .values()
        .filter(|(_, kept)| *kept)
        .map(|(index, _)| *index)
        .collect();
    let live = last
        .into_iter()
        .filter(|(_, (_, kept))| *kept)
        .map(|(peer, _)| peer)
        .collect();
    let dir = path.parent().unwrap_or(Path::new("."));
    let temporary = path.with_extension("log.tmp");
    let mut reader = BufReader::new(File::open(path).map_err(failed)?);
    let mut writer = BufWriter::new(File::create(&temporary).map_err(failed)?);
    let mut index = 0;
    while let Some(entry) = read_entry(&mut reader) {
        if keep.contains(&index) {
            write_entry(&mut writer, &entry).map_err(failed)?;
        }
        index += 1;
    }
    writer.flush().map_err(failed)?;
    writer.get_ref().sync_all().map_err(failed)?;
    fs::rename(&temporary, path).map_err(failed)?;
    sync_dir(dir).map_err(failed)?;
    Ok(live)
}
