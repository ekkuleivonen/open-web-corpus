use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{self, Read};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::atomic::AtomicBool;

use arrow_array::{
    Array, BinaryArray, FixedSizeBinaryArray, RecordBatch, StringArray, UInt64Array,
};
use arrow_ipc::reader::StreamDecoder;
use arrow_ipc::writer::StreamWriter;
use owc_keys::{PEER_KEY_FILE, PeerKey};
use owc_parse::ParseProgram;
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use sha2::{Digest, Sha256};

use crate::archive::Metadata;
use crate::disk::sync_dir;
use crate::record::sha256;
use crate::rows_folder::{build_rows_from, is_complete, rows_folder_name};
use crate::segment::{SegmentName, hex, segment_name};
use crate::snapshot::{Piece, pieces_in};
use crate::store::{corrupt, parts_on_disk};
use crate::{Part, Store, sealed_segments};

fn check_file(source: &Path) -> io::Result<()> {
    if !source.symlink_metadata()?.is_file() {
        return Err(corrupt(format!(
            "{} is not a regular file",
            source.display()
        )));
    }
    Ok(())
}

fn copy_file(source: &Path, target: &Path) -> io::Result<()> {
    check_file(source)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(target)?;
    io::copy(&mut File::open(source)?, &mut file)?;
    file.sync_all()
}

fn stage(parent: &Path, key: PeerKey) -> io::Result<(tempfile::TempDir, Store)> {
    let peer = key.public();
    let prefix = format!(".convert-{}-", hex(&peer));
    for entry in fs::read_dir(parent)? {
        let entry = entry?;
        if !entry.file_name().to_string_lossy().starts_with(&prefix) || !entry.file_type()?.is_dir()
        {
            continue;
        }
        let dir = entry.path();
        let key = dir.join(PEER_KEY_FILE);
        let lock = dir.join("lock");
        if check_file(&lock).is_ok()
            && let Ok(lock) = File::open(lock)
            && lock.try_lock().is_ok()
            && key
                .symlink_metadata()
                .is_ok_and(|file| file.is_file() && file.len() == 32)
            && PeerKey::load(&dir).is_ok_and(|key| key.public() == peer)
        {
            fs::remove_file(key)?;
            sync_dir(&dir)?;
        }
    }
    let tmp = tempfile::Builder::new()
        .prefix(&prefix)
        .permissions(Permissions::from_mode(0o700))
        .tempdir_in(parent)?;
    let store = Store::open_with_initial_key(tmp.path(), u64::MAX, || Ok(key))?;
    Ok((tmp, store))
}

pub fn convert(source: &Path, target: &Path, program: &ParseProgram) -> io::Result<u64> {
    if target.try_exists()? {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} already exists", target.display()),
        ));
    }
    let lock = File::open(source.join("lock"))?;
    lock.try_lock()
        .map_err(|_| io::Error::other("stop the peer before converting its archive"))?;
    let parent = target
        .parent()
        .ok_or_else(|| io::Error::other("the copy needs a parent folder"))?;
    let key_file = source.join(PEER_KEY_FILE);
    check_file(&key_file)?;
    let (tmp, mut store) = stage(parent, PeerKey::load(source)?)?;
    let copy = tmp.path();
    for diary in ["diary.jsonl", "diary.older.jsonl"] {
        if source.join(diary).try_exists()? {
            copy_file(&source.join(diary), &copy.join(diary))?;
        }
    }
    if source.join("crawls").try_exists()? {
        let crawls = copy.join("crawls");
        fs::create_dir(&crawls)?;
        for entry in fs::read_dir(source.join("crawls"))? {
            let entry = entry?;
            copy_file(&entry.path(), &crawls.join(entry.file_name()))?;
        }
        sync_dir(&crawls)?;
    }
    let mut count = 0;
    for part in parts_on_disk(source)? {
        let dir = source.join("parts").join(part.dir());
        count += convert_part(&dir, &part, &mut store)?;
    }
    if count == 0 || store.verify()? != count {
        return Err(corrupt("no complete older collection to convert".into()));
    }
    for (part, segment) in sealed_segments(copy)? {
        let dir = source.join("parts").join(part.dir());
        let name = segment_name(&segment)?;
        let folder = dir.join(rows_folder_name(&name));
        let rows = if is_complete(&folder) {
            vec![Piece {
                folder,
                first: name.first,
                last: name.last,
            }]
        } else {
            pieces_in(&dir)?
        };
        build_rows_from(&part, &segment, program, &AtomicBool::new(false), &rows)?;
    }
    copy_file(&key_file, &copy.join(PEER_KEY_FILE))?;
    if PeerKey::load(copy)?.public() != store.peer() {
        return Err(corrupt("the peer key changed during conversion".into()));
    }
    sync_dir(copy)?;
    fs::rename(copy, target)?;
    sync_dir(parent)?;
    Ok(count)
}

fn convert_part(dir: &Path, part: &Part, store: &mut Store) -> io::Result<u64> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("rows-v") || name == ".DS_Store" {
            continue;
        }
        let archive = name.strip_suffix(".tmp").unwrap_or(&name);
        let open = archive.starts_with("open-") && archive.ends_with(".arrows");
        let sealed = archive.starts_with("segment-") && archive.ends_with(".parquet");
        if !(open || sealed) || !entry.file_type()?.is_file() {
            return Err(corrupt(format!(
                "{} is not an older archive file",
                entry.path().display()
            )));
        }
        if archive == name {
            files.push((open, entry.path()));
        }
    }
    files.sort();
    let mut ids = Vec::new();
    for (open, path) in files {
        let damaged = || corrupt(format!("{} is damaged or incomplete", path.display()));
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(damaged)?;
        let (first, promised, sealed) = if open {
            let stem = name
                .strip_prefix("open-")
                .and_then(|s| s.strip_suffix(".arrows"))
                .ok_or_else(damaged)?;
            let (first, tail) = stem.split_once('-').ok_or_else(damaged)?;
            let (_, last) = tail.rsplit_once('-').ok_or_else(damaged)?;
            (
                first.parse().map_err(|_| damaged())?,
                last.parse().map_err(|_| damaged())?,
                None,
            )
        } else {
            let segment = name
                .strip_prefix("segment-")
                .and_then(|s| s.strip_suffix(".parquet"))
                .and_then(SegmentName::parse)
                .ok_or_else(damaged)?;
            (segment.first, segment.last, Some(segment))
        };
        if first == 0 || first > ids.len() as u64 + 1 || (!open && first != ids.len() as u64 + 1) {
            return Err(damaged());
        }
        let mut next = first;
        let mut hash = Sha256::new();
        let mut accept = |batch: RecordBatch| -> io::Result<()> {
            for row in 0..batch.num_rows() {
                let (meta, document) = visit(&batch, row).ok_or_else(damaged)?;
                let record = meta.check(part, next)?;
                if record.body_sha256.is_some()
                    || record.fingerprint.as_deref().copied() != document.map(sha256)
                {
                    return Err(damaged());
                }
                hash.update(meta.capture_id);
                if let Some(previous) = ids.get((next - 1) as usize) {
                    if previous != &meta.capture_id {
                        return Err(corrupt(format!("{part} has two different captures {next}")));
                    }
                } else {
                    ids.push(meta.capture_id);
                    store.append(part, meta, &record, document)?;
                }
                next += 1;
            }
            Ok(())
        };
        catch_unwind(AssertUnwindSafe(|| batches(&path, open, &mut accept)))
            .map_err(|_| damaged())??;
        if next == first
            || next <= promised
            || sealed.is_some_and(|s| next != s.last + 1 || hash.finalize().as_slice() != s.id)
        {
            return Err(damaged());
        }
        store.seal(part)?;
    }
    if ids.is_empty() {
        return Err(corrupt(format!(
            "no older captures found in {}",
            dir.display()
        )));
    }
    Ok(ids.len() as u64)
}

fn batches(
    path: &Path,
    open: bool,
    accept: &mut impl FnMut(RecordBatch) -> io::Result<()>,
) -> io::Result<()> {
    let mut file = File::open(path)?;
    if open {
        let incomplete = |error| {
            corrupt(format!(
                "{} could not be read: {error}. If the old peer crashed, back up the original, start and stop the old build on a separate copy, then check that copy before converting it",
                path.display()
            ))
        };
        let mut decoder = StreamDecoder::new();
        let mut original = Sha256::new();
        let mut encoded = Sha256::new();
        let mut stream = None;
        let mut buffer = vec![0; 64 * 1024];
        loop {
            let read = file.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            original.update(&buffer[..read]);
            let mut bytes = buffer[..read].to_vec().into();
            while let Some(batch) = decoder.decode(&mut bytes).map_err(incomplete)? {
                let writer = match &mut stream {
                    Some(writer) => writer,
                    None => stream.insert(
                        StreamWriter::try_new(Vec::new(), &batch.schema())
                            .map_err(io::Error::other)?,
                    ),
                };
                writer.write(&batch).map_err(io::Error::other)?;
                encoded.update(writer.get_ref());
                writer.get_mut().clear();
                accept(batch)?;
            }
        }
        decoder.finish().map_err(incomplete)?;
        let original = original.finalize();
        if let Some(mut writer) = stream
            && encoded.clone().finalize() != original
        {
            writer.finish().map_err(io::Error::other)?;
            encoded.update(writer.get_ref());
            if encoded.finalize() != original {
                return Err(corrupt(format!(
                    "{} has an unexpected layout",
                    path.display()
                )));
            }
        }
    } else {
        let reader = ParquetRecordBatchReaderBuilder::try_new(file)
            .map_err(io::Error::other)?
            .with_batch_size(16)
            .build()
            .map_err(io::Error::other)?;
        for batch in reader {
            accept(batch.map_err(io::Error::other)?)?;
        }
    }
    Ok(())
}

fn visit(batch: &RecordBatch, at: usize) -> Option<(Metadata, Option<&[u8]>)> {
    let column = |name: &str| {
        batch
            .column_by_name(name)
            .filter(|array| array.is_valid(at))
    };
    let fixed = |name: &str| {
        Some(
            column(name)?
                .as_any()
                .downcast_ref::<FixedSizeBinaryArray>()?
                .value(at),
        )
    };
    let document = batch
        .column_by_name("document")?
        .as_any()
        .downcast_ref::<BinaryArray>()?;
    let meta = Metadata {
        part: column("part")?
            .as_any()
            .downcast_ref::<StringArray>()?
            .value(at)
            .to_owned(),
        sequence: column("sequence")?
            .as_any()
            .downcast_ref::<UInt64Array>()?
            .value(at),
        capture_id: fixed("capture_id")?.try_into().ok()?,
        record: column("record")?
            .as_any()
            .downcast_ref::<BinaryArray>()?
            .value(at)
            .to_vec(),
        signature: fixed("signature")?.try_into().ok()?,
        following: 0,
    };
    Some((meta, document.is_valid(at).then(|| document.value(at))))
}

#[cfg(test)]
#[test]
fn staging_keeps_the_key_in_memory_and_recovers_only_an_inactive_copy_of_the_same_key() {
    let parent = tempfile::tempdir().unwrap();
    let source = parent.path().join("source");
    let key = PeerKey::load_or_create(&source).unwrap();
    let retry = || stage(parent.path(), PeerKey::load(&source).unwrap()).unwrap();
    let (tmp, store) = retry();
    let staged = tmp.path().join(PEER_KEY_FILE);
    assert_eq!(store.peer(), key.public());
    assert!(!staged.exists());
    copy_file(&source.join(PEER_KEY_FILE), &staged).unwrap();
    let (other, other_store) = retry();
    assert!(staged.exists());
    let unrelated = PeerKey::load_or_create(other.path()).unwrap();
    drop(other_store);
    drop(store);
    drop(retry());
    assert!(!staged.exists());
    assert_eq!(PeerKey::load(&source).unwrap().public(), key.public());
    assert_eq!(
        PeerKey::load(other.path()).unwrap().public(),
        unrelated.public()
    );
}
