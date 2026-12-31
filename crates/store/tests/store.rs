#[path = "../../test_peer.rs"]
mod test_peer;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use owc_store::{ArchivePolicy, CaptureRecord, Segment, SignedCapture, Store};
use std::sync::atomic::AtomicU64;
use std::time::{Duration, UNIX_EPOCH};

fn segment() -> Segment {
    Segment::from_key("example.com")
}

fn segment_dir(dir: &Path) -> PathBuf {
    dir.join("parts").join(segment().dir())
}

fn files(dir: &Path, prefix: &str) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(segment_dir(dir))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(prefix)
        })
        .collect();
    found.sort();
    found
}

fn record_pages(store: &mut Store, pages: &[(&str, usize)]) {
    for (path, size) in pages {
        let mut record = CaptureRecord::new(&format!("https://example.com{path}"), 1, "r1");
        record.http_status = Some(200);
        let document = format!("<p>{path}</p>").repeat(*size);
        store
            .record_response(
                &segment(),
                record,
                Some(document.as_bytes()),
                Some(document.as_bytes()),
            )
            .unwrap();
    }
}

fn urls(store: &Store) -> Vec<String> {
    store
        .captures(&segment())
        .unwrap()
        .into_iter()
        .map(|stored| stored.record.url)
        .collect()
}

#[test]
fn an_unrecoverable_document_is_rejected_before_confirming_any_bytes() {
    use flate2::{Compression, write::GzEncoder};
    use std::io::Write;
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/before", 1)]);
    let mut record = CaptureRecord::new("https://example.com/terms", 2, "r1");
    record.http_status = Some(200);
    record
        .response_headers
        .push(owc_store::header(b"content-encoding", b"gzip"));
    let text = b"<h2>Cancellation</h2>";
    let mut gzip = GzEncoder::new(Vec::new(), Compression::fast());
    gzip.write_all(text).unwrap();
    let mut body = gzip.finish().unwrap();
    body[3] |= 0x80;
    assert!(
        store
            .record_response(&segment(), record.clone(), Some(&body), Some(text))
            .is_err()
    );
    body[3] = 0;
    assert!(
        store
            .record_response(&segment(), record.clone(), Some(&body), Some(b"different"))
            .is_err()
    );
    record.response_headers.clear();
    assert!(
        store
            .record_response(&segment(), record.clone(), None, Some(text))
            .is_err()
    );
    assert!(
        store
            .record_response(&segment(), record, Some(b"raw"), Some(text))
            .is_err()
    );
    assert!(!store.is_broken());
    record_pages(&mut store, &[("/after", 1)]);
    drop(store);
    let store = Store::open(dir.path()).unwrap();
    assert_eq!(store.verify().unwrap(), 2);
    assert_eq!(
        urls(&store),
        ["https://example.com/before", "https://example.com/after"]
    );
}

#[test]
fn unsupported_archives_are_refused_before_recovery_touches_the_segment() {
    for name in ["open-1.arrows", "segment-1.parquet"] {
        let dir = test_peer::folder().unwrap();
        drop(Store::open(dir.path()).unwrap());
        let segment = segment_dir(dir.path());
        fs::create_dir_all(&segment).unwrap();
        fs::write(segment.join(name), b"original").unwrap();
        fs::write(segment.join("head.tmp"), b"unfinished").unwrap();
        let error = Store::open(dir.path()).err().unwrap().to_string();
        assert!(error.contains("unsupported archive"), "{error}");
        assert!(error.contains(name), "{error}");
        assert_eq!(fs::read(segment.join(name)).unwrap(), b"original");
        assert_eq!(fs::read(segment.join("head.tmp")).unwrap(), b"unfinished");
    }
}

#[test]
fn opening_a_store_never_creates_or_replaces_missing_keys() {
    let dir = tempfile::tempdir().unwrap();
    assert!(Store::open(dir.path()).is_err());
    assert!(fs::read_dir(dir.path()).unwrap().next().is_none());
    let fleet = owc_keys::FleetSecret::generate([1; 32]);
    owc_keys::create(dir.path(), &fleet).unwrap();
    drop(Store::open(dir.path()).unwrap());
    for name in [owc_keys::FLEET_KEY, "peer.key"] {
        let key = dir.path().join(name);
        let saved = fs::read(&key).unwrap();
        fs::remove_file(&key).unwrap();
        assert!(Store::open(dir.path()).is_err());
        assert!(!key.exists());
        owc_keys::save_private(&key, &saved).unwrap();
    }
}

#[test]
fn a_second_store_on_the_same_directory_is_refused() {
    let dir = test_peer::folder().unwrap();
    let _first = Store::open(dir.path()).unwrap();
    assert!(Store::open(dir.path()).is_err());
}

#[test]
fn a_closed_store_can_be_opened_again_while_other_programs_start() {
    let dir = test_peer::folder().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let starting = {
        let stop = stop.clone();
        thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                Command::new("true").status().unwrap();
            }
        })
    };
    let refused = (0..300)
        .filter(|_| Store::open(dir.path()).is_err())
        .count();
    stop.store(true, Ordering::Relaxed);
    starting.join().unwrap();
    assert_eq!(refused, 0);
}

fn open_warc(dir: &Path) -> Option<PathBuf> {
    let mut paths = fs::read_dir(dir.join("archive"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.to_string_lossy().ends_with(".warc.gz"));
    let open = paths.next();
    assert!(paths.next().is_none());
    open
}

fn copy_index(dir: &Path, dest: &Path) -> PathBuf {
    fs::create_dir_all(segment_dir(dest)).unwrap();
    fs::create_dir_all(dest.join("archive")).unwrap();
    for path in [
        dir.join("peer.key"),
        dir.join("fleet.key"),
        fs::read_dir(dir.join("archive"))
            .unwrap()
            .flatten()
            .find(|entry| entry.file_name().to_string_lossy().starts_with("writer-"))
            .unwrap()
            .path(),
        segment_dir(dir).join("head"),
        files(dir, "open-").pop().unwrap(),
    ] {
        fs::copy(&path, dest.join(path.strip_prefix(dir).unwrap())).unwrap();
    }
    dest.join("archive")
        .join(open_warc(dir).unwrap().file_name().unwrap())
}

#[test]
fn redirects_in_one_segment_keep_separate_files_and_deadlines_across_restart() {
    let now = Arc::new(AtomicU64::new(0));
    let open = |path: &Path| {
        let clock = now.clone();
        Store::open_with(
            path,
            ArchivePolicy {
                now: Box::new(move || {
                    UNIX_EPOCH + Duration::from_secs(clock.load(Ordering::Relaxed))
                }),
                ..Default::default()
            },
        )
        .unwrap()
    };
    for (start, deadline) in [(36000, 36900), (86399, 86400)] {
        let dir = test_peer::folder().unwrap();
        now.store(start, Ordering::Relaxed);
        let mut store = open(dir.path());
        record_pages(&mut store, &[("/first", 1)]);
        store.finish_index(&segment()).unwrap();
        let path = open_warc(dir.path()).unwrap();
        now.store(deadline - 60.min(deadline - start), Ordering::Relaxed);
        let record = CaptureRecord::new("https://another.test/", 2, "r2");
        let capture = store
            .record_response(&segment(), record, None, None)
            .unwrap();
        record_pages(&mut store, &[("/last", 1)]);
        assert_eq!(store.verify().unwrap(), 3);
        let bytes = fs::read(&path).unwrap();
        drop(store);
        let mut store = open(dir.path());
        assert_eq!(store.pending(capture.capture_id), Some(true));
        now.store(deadline, Ordering::Relaxed);
        if start == 36000 {
            store.seal_due().unwrap();
        } else {
            drop(store);
            store = open(dir.path());
        }
        assert!(!path.exists());
        assert_eq!(store.pending(capture.capture_id), Some(start == 36000));
        if start == 36000 {
            assert!(open_warc(dir.path()).is_some());
            now.store(deadline + 840, Ordering::Relaxed);
            store.seal_due().unwrap();
        }
        assert!(open_warc(dir.path()).is_none());
        assert_eq!(store.pending(capture.capture_id), Some(false));
        assert_eq!(store.verify().unwrap(), 3);
        let sealed = dir
            .path()
            .join("archive/1970-01-01")
            .join(format!("{}.warc.gz", blake3::hash(&bytes)));
        let mut crawls = Vec::new();
        owc_store::read_warc(&sealed, |capture, span| {
            let one = &bytes[span.start as usize..span.end as usize];
            let signed = owc_store::signed_capture(one, capture.capture_id)?;
            assert_eq!(signed.record(), &capture.record);
            assert_eq!(*signed.signature(), capture.signature);
            assert!(owc_store::signed_capture(one, [0; 32]).is_err());
            assert!(owc_store::signed_capture(&bytes, capture.capture_id).is_err());
            assert!(owc_store::signed_capture(&one[..one.len() - 1], capture.capture_id).is_err());
            crawls.push(capture.record.crawl);
            Ok(())
        })
        .unwrap();
        assert_eq!(crawls, ["r1", "r1"]);
    }
}

#[test]
fn deleting_one_segments_sealed_files_leaves_its_open_file_and_other_sites_alone() {
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let mut expected = Vec::new();
    for page in ["/first", "/second"] {
        record_pages(&mut store, &[(page, 1)]);
        expected.push(store.seal().unwrap().unwrap());
    }
    expected.sort();
    let other = Segment::from_key("another.test");
    let record = CaptureRecord::new("https://news.another.test/", 2, "other");
    store.record_response(&other, record, None, None).unwrap();
    let sealed = store.seal().unwrap().unwrap();
    record_pages(&mut store, &[("/open", 1)]);
    let open = open_warc(dir.path()).unwrap();
    drop(store);
    let mut store = Store::open(dir.path()).unwrap();
    assert_eq!(store.sealed_files("example.com").unwrap(), expected);
    store.delete_sealed_files("example.com").unwrap();
    assert!(store.sealed_files("example.com").unwrap().is_empty());
    assert!(expected.iter().all(|path| !path.exists()));
    assert!(open.exists());
    assert_eq!(store.sealed_files("another.test").unwrap(), [sealed]);
    assert_eq!(store.captures(&other).unwrap().len(), 1);
}

#[test]
fn the_compressed_target_survives_restart_and_never_splits_a_capture() {
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open_with(
        dir.path(),
        ArchivePolicy {
            resources: Box::new(|| (None, Some(16 << 20))),
            ..Default::default()
        },
    )
    .unwrap();
    let mut body = vec![0; 2 << 20];
    blake3::Hasher::new()
        .finalize_xof()
        .fill(&mut body[..600 << 10]);
    let append = |store: &mut Store, url| {
        let mut record = CaptureRecord::new(url, 1, "r1");
        record.http_status = Some(200);
        store
            .record_response(&segment(), record, Some(&body), Some(&body))
            .unwrap();
    };
    append(&mut store, "https://example.com/a");
    let path = open_warc(dir.path()).unwrap();
    assert!(path.metadata().unwrap().len() < 1 << 20);
    drop(store);
    let mut store = Store::open(dir.path()).unwrap();
    append(&mut store, "https://example.com/b");
    assert!(open_warc(dir.path()).is_none());
    assert_eq!(store.verify().unwrap(), 2);
}

#[test]
fn a_lost_site_index_must_not_truncate_its_archive() {
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let other = Segment::from_key("another.test");
    store
        .record_response(
            &other,
            CaptureRecord::new("https://another.test/", 2, "r2"),
            None,
            None,
        )
        .unwrap();
    store.finish_index(&other).unwrap();
    drop(store);
    let file = open_warc(dir.path()).unwrap();
    let bytes = fs::read(&file).unwrap();
    fs::rename(
        dir.path().join("parts/-another.test"),
        dir.path().join("missing"),
    )
    .unwrap();
    assert!(
        Store::open(dir.path())
            .unwrap()
            .paused("another.test")
            .is_some()
    );
    assert_eq!(fs::read(&file).unwrap(), bytes);
}

#[test]
fn a_capture_cut_off_at_any_byte_is_dropped_and_the_rest_kept() {
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 5), ("/b", 5)]);
    let open = open_warc(dir.path()).unwrap();
    let head = fs::read(segment_dir(dir.path()).join("head")).unwrap();
    let before_last = fs::metadata(&open).unwrap().len() as usize;
    record_pages(&mut store, &[("/c", 5)]);
    drop(store);
    let whole = fs::read(&open).unwrap();
    for cut in before_last..=whole.len() {
        let copy = tempfile::tempdir().unwrap();
        let dest = copy_index(dir.path(), copy.path());
        fs::write(segment_dir(copy.path()).join("head"), &head).unwrap();

        fs::write(dest, &whole[..cut]).unwrap();
        let mut store =
            Store::open(copy.path()).unwrap_or_else(|error| panic!("cut at {cut}: {error}"));
        assert_eq!(urls(&store).len(), 2, "cut at {cut}");
        record_pages(&mut store, &[("/d", 1)]);
        assert_eq!(urls(&store)[2], "https://example.com/d", "cut at {cut}");
    }
}

#[test]
fn sealing_renames_the_same_archive_and_does_not_change_a_snapshot() {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 2), ("/b", 2)]);
    let snapshot = store.segment_snapshot(&segment()).unwrap().unwrap();
    let before = store.captures(&segment()).unwrap();
    record_pages(&mut store, &[("/c", 2)]);
    let open = open_warc(dir.path()).unwrap();
    #[cfg(unix)]
    let original = fs::metadata(&open).unwrap();
    let bytes = fs::read(&open).unwrap();
    let sealed = store.seal().unwrap().unwrap();
    assert!(!open.exists());
    #[cfg(unix)]
    assert_eq!(fs::metadata(&sealed).unwrap().ino(), original.ino());
    assert_eq!(fs::read(sealed).unwrap(), bytes);
    record_pages(&mut store, &[("/d", 2)]);
    let mut held = Vec::new();
    snapshot
        .each_capture(|capture| {
            held.push(capture);
            Ok(())
        })
        .unwrap();
    assert_eq!(held, before);
    assert_eq!(store.verify().unwrap(), 4);
}

#[test]
fn a_chunk_whose_name_does_not_match_its_captures_is_found() {
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 2)]);
    let name = store.finish_index(&segment()).unwrap().unwrap();
    let renamed = format!("{}{}.offsets", &name[..50], "0".repeat(64));
    fs::rename(
        segment_dir(dir.path()).join(&name),
        segment_dir(dir.path()).join(renamed),
    )
    .unwrap();
    assert!(store.verify().is_err());
}

#[test]
fn damage_to_any_byte_before_the_last_capture_loses_nothing_silently() {
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 1), ("/b", 1)]);
    let open = open_warc(dir.path()).unwrap();
    let last_starts = fs::metadata(&open).unwrap().len() as usize;
    record_pages(&mut store, &[("/c", 1)]);
    drop(store);
    let original = fs::read(&open).unwrap();
    let copy = tempfile::tempdir().unwrap();
    let damaged_path = copy_index(dir.path(), copy.path());
    for at in 0..last_starts {
        let mut damaged = original.clone();
        damaged[at] ^= 0x41;
        fs::write(&damaged_path, &damaged).unwrap();
        let store = Store::open(copy.path()).unwrap();
        assert!(store.paused("example.com").is_some(), "byte {at}");
        assert_eq!(fs::read(&damaged_path).unwrap(), damaged, "byte {at}");
    }
}

#[test]
fn metadata_skips_response_members_but_verification_checks_them() {
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 40)]);
    let open = open_warc(dir.path()).unwrap();
    let end = fs::metadata(&open).unwrap().len() as usize;
    record_pages(&mut store, &[("/b", 40)]);
    let expected = store.records(&segment()).unwrap();
    for sealed in [false, true] {
        let path = if sealed {
            store.seal().unwrap().unwrap()
        } else {
            open.clone()
        };
        let mut bytes = fs::read(&path).unwrap();
        bytes[end - 8] ^= 1;
        fs::write(&path, &bytes).unwrap();
        assert_eq!(store.records(&segment()).unwrap(), expected);
        assert!(store.verify().is_err());
        bytes[end - 8] ^= 1;
        let replacement = dir.path().join("replacement");
        fs::write(&replacement, bytes).unwrap();
        fs::rename(replacement, &path).unwrap();
        assert!(!store.damaged("example.com"));
        assert_eq!(store.verify().unwrap(), 2);
    }
}

#[test]
fn verify_finds_captures_missing_from_the_end() {
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 2)]);
    store.finish_index(&segment()).unwrap();
    record_pages(&mut store, &[("/b", 2)]);
    store.finish_index(&segment()).unwrap();
    fs::remove_file(files(dir.path(), "segment-").pop().unwrap()).unwrap();
    assert!(store.verify().is_err());
}

#[test]
fn two_different_captures_with_one_number_pause_the_site() {
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 2)]);
    store.finish_index(&segment()).unwrap();
    drop(store);
    let other = tempfile::tempdir().unwrap();
    for file in ["peer.key", "fleet.key"] {
        fs::copy(dir.path().join(file), other.path().join(file)).unwrap();
    }
    let mut rival = Store::open(other.path()).unwrap();
    record_pages(&mut rival, &[("/x", 2)]);
    drop(rival);
    let rival_file = files(other.path(), "open-").pop().unwrap();
    fs::copy(
        &rival_file,
        segment_dir(dir.path()).join(rival_file.file_name().unwrap()),
    )
    .unwrap();
    assert!(
        Store::open(dir.path())
            .unwrap()
            .paused("example.com")
            .is_some()
    );
}

#[test]
fn a_stray_file_beside_the_segments_does_not_stop_the_store() {
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 2)]);
    drop(store);
    fs::write(dir.path().join("parts/.DS_Store"), b"x").unwrap();
    fs::write(dir.path().join("parts/-example.com/.DS_Store"), b"x").unwrap();
    assert_eq!(urls(&Store::open(dir.path()).unwrap()).len(), 1);
}

#[test]
fn truncating_a_confirmed_capture_or_corrupting_the_checkpoint_does_not_look_like_an_interruption()
{
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 2), ("/b", 2)]);
    drop(store);
    for file in [
        files(dir.path(), "open-").pop().unwrap(),
        segment_dir(dir.path()).join("head"),
        open_warc(dir.path()).unwrap(),
    ] {
        let bytes = fs::read(&file).unwrap();
        fs::write(&file, &bytes[..bytes.len() - 1]).unwrap();
        let store = Store::open(dir.path()).unwrap();
        assert!(store.paused("example.com").is_some());
        assert!(store.segments().contains(&segment()));
        assert_eq!(fs::read(&file).unwrap(), &bytes[..bytes.len() - 1]);
        fs::write(&file, bytes).unwrap();
    }
}

#[test]
fn a_missing_chunk_before_an_open_file_pauses_the_site() {
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 2)]);
    store.finish_index(&segment()).unwrap();
    record_pages(&mut store, &[("/b", 2)]);
    store.finish_index(&segment()).unwrap();
    record_pages(&mut store, &[("/c", 2)]);
    drop(store);
    fs::remove_file(files(dir.path(), "segment-").pop().unwrap()).unwrap();
    assert!(
        Store::open(dir.path())
            .unwrap()
            .paused("example.com")
            .is_some()
    );
    assert_eq!(files(dir.path(), "open-").len(), 1);
}

#[cfg(unix)]
#[test]
fn after_a_failed_write_the_store_takes_nothing_more_until_reopened() {
    use std::os::unix::fs::PermissionsExt;
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 2)]);
    let read_only = fs::Permissions::from_mode(0o500);
    fs::set_permissions(segment_dir(dir.path()), read_only).unwrap();
    assert!(store.finish_index(&segment()).is_err());
    fs::set_permissions(segment_dir(dir.path()), fs::Permissions::from_mode(0o700)).unwrap();
    let record = CaptureRecord::new("https://example.com/b", 1, "r1");
    assert!(
        store
            .record_response(&segment(), record, None, None)
            .is_err()
    );
    drop(store);
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/b", 2)]);
    assert_eq!(urls(&store).len(), 2);
}

#[test]
fn a_store_opens_at_a_bare_relative_path() {
    let name = format!("store-at-a-relative-path-{}", std::process::id());
    fs::create_dir(&name).unwrap();
    owc_keys::create(Path::new(&name), &owc_keys::FleetSecret::generate([1; 32])).unwrap();
    let opened = Store::open(Path::new(&name)).map(|_| ());
    fs::remove_dir_all(&name).ok();
    opened.unwrap();
}

#[test]
fn damage_to_any_byte_of_a_chunk_is_reported_not_crashed_on() {
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 1), ("/b", 1)]);
    let chunk = store.seal().unwrap().unwrap();
    let recorded = urls(&store);
    drop(store);
    let original = fs::read(&chunk).unwrap();
    let store = Store::open(dir.path()).unwrap();
    for at in 0..original.len() {
        let mut damaged = original.clone();
        damaged[at] ^= 0x41;
        fs::write(&chunk, &damaged).unwrap();
        if store.verify().is_ok() {
            assert_eq!(urls(&store), recorded, "byte {at}");
        }
    }
}

fn renumbered(dir: &Path, first: &str) -> PathBuf {
    let open = files(dir, "open-").pop().unwrap();
    let moved = open.with_file_name(open.file_name().unwrap().to_string_lossy().replacen(
        "open-00000000000000000001",
        first,
        1,
    ));
    fs::rename(&open, &moved).unwrap();
    moved
}

#[test]
fn an_open_file_whose_captures_do_not_start_where_its_name_says_is_refused() {
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 1), ("/b", 1), ("/c", 1)]);
    drop(store);
    renumbered(dir.path(), "open-00000000000000000002");
    assert!(
        Store::open(dir.path())
            .unwrap()
            .paused("example.com")
            .is_some()
    );
}

#[test]
fn an_open_file_numbered_from_zero_is_refused_not_crashed_on() {
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 1)]);
    drop(store);
    renumbered(dir.path(), "open-00000000000000000000");
    assert!(
        Store::open(dir.path())
            .unwrap()
            .paused("example.com")
            .is_some()
    );
}

#[test]
fn a_failed_checkpoint_never_publishes_a_complete_but_unconfirmed_capture() {
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 2)]);
    let confirmed = store.captures(&segment()).unwrap();
    fs::write(segment_dir(dir.path()).join("head.tmp"), b"occupied").unwrap();
    let mut record = CaptureRecord::new("https://example.com/b", 2, "r1");
    record.http_status = Some(200);
    let body = Some(b"unconfirmed".as_slice());
    assert!(
        store
            .record_response(&segment(), record, body, body)
            .is_err()
    );
    assert!(store.is_broken());
    assert_eq!(store.captures(&segment()).unwrap(), confirmed);
    drop(store);
    let mut store = Store::open(dir.path()).unwrap();
    assert_eq!(store.captures(&segment()).unwrap(), confirmed);
    record_pages(&mut store, &[("/c", 2)]);
    assert_eq!(
        urls(&store),
        ["https://example.com/a", "https://example.com/c"]
    );
}

#[test]
fn a_dispatcher_checks_the_fetcher_signature_and_body_before_archiving() {
    use owc_store::SignedCapture;
    let a = test_peer::folder().unwrap();
    let b = test_peer::folder().unwrap();
    let fetcher = Store::open(a.path()).unwrap();
    let mut receiver = Store::open(b.path()).unwrap();
    let mut record = CaptureRecord::new("https://example.com/terms", 1, "crawl-1");
    record.http_status = Some(200);
    record.fetch_country = Some(("FI".into(), "operator".into()));
    let first = fetcher
        .prepare(record, Some(b"terms"), Some(b"terms"))
        .unwrap();
    let decode = |peer, signature, body: &'static [u8]| {
        SignedCapture::from_peer(peer, first.encoded().into(), signature, body.into(), None)
    };
    let sig = *first.signature();
    let mut changed = sig;
    changed[0] ^= 1;
    assert!(decode(receiver.peer(), sig, b"terms").is_err());
    let impostor = owc_keys::load(b.path()).unwrap();
    let forgery = impostor.sign(&owc_store::record::signed_message(first.encoded()));
    assert!(decode(impostor.public(), forgery.to_bytes(), b"terms").is_err());
    assert!(decode(fetcher.peer(), changed, b"terms").is_err());
    assert!(decode(fetcher.peer(), sig, b"Terms").is_err());
    let original = decode(fetcher.peer(), sig, b"terms").unwrap();
    receiver.archive_group(&[original]).unwrap();
    drop(receiver);
    let receiver = Store::open(b.path()).unwrap();
    let captures = receiver.captures(&segment()).unwrap();
    assert_eq!(captures[0].signature, sig);
    assert_eq!(captures[0].record, *first.record());
}

#[cfg(target_os = "linux")]
#[test]
fn archiving_many_sites_does_not_keep_a_file_open_for_each_site() {
    let a = test_peer::folder().unwrap();
    let b = test_peer::folder().unwrap();
    let fetcher = Store::open(a.path()).unwrap();
    let mut receiver = Store::open(b.path()).unwrap();
    for n in 0..64 {
        let site = format!("company{n}.test");
        let record = CaptureRecord::new(&format!("https://{site}/terms"), n, "terms");
        let capture = fetcher.prepare(record, None, None).unwrap();
        receiver.archive_group(&[capture]).unwrap();
    }
    let open_files = || {
        fs::read_dir("/proc/self/fd")
            .unwrap()
            .filter_map(|entry| fs::read_link(entry.ok()?.path()).ok())
            .filter(|path| path.starts_with(b.path()))
            .count()
    };
    assert!(open_files() <= 1);
    drop(receiver);
    let receiver = Store::open(b.path()).unwrap();
    assert!(open_files() <= 1);
    assert_eq!(receiver.verify().unwrap(), 64);
}

#[test]
fn local_sql_offsets_follow_the_signed_original_across_reordering_and_sealing() {
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let mut captures = Vec::new();
    for n in 1..=3 {
        let mut record = CaptureRecord::new("https://example.com/terms", n, "r1");
        record.http_status = Some(200);
        let body = [n as u8; 512];
        let mut capture = store.prepare(record, Some(&body), Some(&body)).unwrap();
        store.original(&segment(), &mut capture).unwrap();
        captures.push(capture);
    }
    store.keep_rows(&segment(), &captures[2]).unwrap();
    store.seal().unwrap();
    store.keep_rows(&segment(), &captures[0]).unwrap();
    drop(store);
    let mut store = Store::open(dir.path()).unwrap();
    store.keep_rows(&segment(), &captures[2]).unwrap();
    assert_eq!(store.verify().unwrap(), 3);
    let rows = store.captures(&segment()).unwrap();
    assert_eq!(rows.len(), 2);
    for (row, n) in rows.iter().zip([3, 1]) {
        assert_eq!(row.capture_id, captures[n - 1].id());
        assert_eq!(row.document.as_deref(), Some([n as u8; 512].as_slice()));
    }
    let path = &files(dir.path(), "open-")[0];
    let mut bytes = fs::read(path).unwrap();
    assert_eq!(bytes.len(), 80);
    bytes[8] ^= 1;
    fs::write(path, bytes).unwrap();
    assert!(store.verify().is_err());
}

#[test]
fn a_stale_replay_check_cannot_duplicate_a_capture_or_stop_the_next_archive() {
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let mut first = store
        .prepare(
            CaptureRecord::new("https://example.com/terms", 1, "r1"),
            None,
            None,
        )
        .unwrap();
    let mut next = store
        .prepare(
            CaptureRecord::new("https://example.com/terms", 2, "r1"),
            None,
            None,
        )
        .unwrap();
    store.original(&segment(), &mut first).unwrap();
    let stale = store.plan_rows(&segment(), &first).prepare().unwrap();
    store.keep_rows(&segment(), &first).unwrap();
    assert!(store.commit_rows(stale).is_err());
    let replay = store.plan_rows(&segment(), &first);
    store.original(&segment(), &mut next).unwrap();
    store.commit_rows(replay.prepare().unwrap()).unwrap();
    fs::write(segment_dir(dir.path()).join("head.tmp"), b"occupied").unwrap();
    assert!(store.keep_rows(&segment(), &next).is_err());
    assert!(store.unconfirmed());
    assert!(store.keep_rows(&segment(), &next).is_err());
    let mut last = store
        .prepare(
            CaptureRecord::new("https://example.com/terms", 3, "r1"),
            None,
            None,
        )
        .unwrap();
    store.original(&segment(), &mut last).unwrap();
    drop(store);
    let mut store = Store::open(dir.path()).unwrap();
    assert_eq!(store.verify().unwrap(), 3);
    assert_eq!(store.records(&segment()).unwrap().len(), 1);
    store.keep_rows(&segment(), &next).unwrap();
    assert_eq!(store.records(&segment()).unwrap().len(), 2);
}

#[test]
fn a_holder_resumes_at_its_checkpoint_and_checks_the_file_before_sealing() {
    let a = test_peer::folder().unwrap();
    let b = test_peer::folder().unwrap();
    let mut writer = Store::open(a.path()).unwrap();
    let mut holder = Store::open(b.path()).unwrap();
    let site = "example.com";
    record_pages(&mut writer, &[("/one", 1), ("/two", 2)]);
    let first = writer.open_chunk(site).unwrap();
    let bytes = fs::read(open_warc(a.path()).unwrap()).unwrap();
    holder.follow(site, first, 0, &bytes).unwrap();
    let path = open_warc(b.path()).unwrap();
    drop(holder);
    use std::io::Write;
    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(b"interrupted")
        .unwrap();
    let mut holder = Store::open_with(
        b.path(),
        ArchivePolicy {
            max_age: Duration::ZERO,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(holder.open_chunk(site), Some(first));
    assert_eq!(fs::read(&path).unwrap(), bytes);
    record_pages(&mut writer, &[("/three", 1)]);
    let end = writer.open_chunk(site).unwrap();
    let sealed = writer.seal().unwrap().unwrap();
    let bytes = fs::read(&sealed).unwrap();
    let tail = &bytes[first.end as usize..];
    assert!(holder.follow(site, end, 0, tail).is_err());
    let mut wrong = end;
    wrong.hash[0] ^= 1;
    assert!(holder.follow(site, wrong, first.end, tail).is_err());
    assert_eq!(holder.open_chunk(site), Some(first));
    holder.follow(site, end, first.end, tail).unwrap();
    let mut damaged = bytes.clone();
    damaged[1] ^= 1;
    fs::write(&path, damaged).unwrap();
    assert!(holder.seal_followed(site, end).is_err());
    assert!(holder.paused(site).is_some());
    let replacement = b.path().join("replacement");
    fs::write(&replacement, &bytes).unwrap();
    fs::rename(replacement, &path).unwrap();
    let copy = holder.seal_followed(site, end).unwrap();
    assert_eq!(sealed.file_name(), copy.file_name());
    assert_eq!(fs::read(copy).unwrap(), bytes);
    assert!(
        holder
            .follow(site, first, 0, &bytes[..first.end as usize])
            .is_err()
    );
    assert!(!holder.is_broken());
    assert_eq!(holder.verify().unwrap(), 3);
}

#[test]
fn a_capture_in_two_followed_files_has_one_local_offset() -> std::io::Result<()> {
    let a = test_peer::folder()?;
    let b = test_peer::folder()?;
    let h = test_peer::folder()?;
    let mut first = Store::open(a.path())?;
    let mut second = Store::open(b.path())?;
    let signed = first.prepare(
        CaptureRecord::new("https://example.com/shared", 1, "r1"),
        None,
        None,
    )?;
    first.archive_group(std::slice::from_ref(&signed))?;
    record_pages(&mut second, &[("/new", 1)]);
    second.archive_group(&[signed])?;
    for writer in [&mut first, &mut second] {
        let path = writer.seal()?.unwrap();
        let file = writer.sealed_chunks("example.com")?[0];
        let bytes = fs::read(&path)?;
        let mut holder = Store::open(h.path())?;
        holder.follow("example.com", file, 0, &bytes)?;
        drop(holder);
        let mut holder = Store::open(h.path())?;
        let copy = holder.seal_followed("example.com", file)?;
        assert_eq!(path.file_name(), copy.file_name());
        assert_eq!(fs::read(copy)?, bytes);
    }
    let holder = Store::open(h.path())?;
    assert_eq!(holder.verify()?, 2);
    assert_eq!(
        urls(&holder),
        ["https://example.com/shared", "https://example.com/new"]
    );
    Ok(())
}

#[test]
fn a_second_writer_cannot_displace_a_followed_file() -> std::io::Result<()> {
    let a = test_peer::folder()?;
    let b = test_peer::folder()?;
    let h = test_peer::folder()?;
    let mut first = Store::open(a.path())?;
    let mut second = Store::open(b.path())?;
    let mut holder = Store::open(h.path())?;
    let site = "example.com";
    record_pages(&mut first, &[("/first", 1)]);
    let open = first.open_chunk(site).unwrap();
    let before = fs::read(open_warc(a.path()).unwrap())?;
    holder.follow(site, open, 0, &before)?;
    record_pages(&mut second, &[("/second", 1)]);
    let other = second.open_chunk(site).unwrap();
    let bytes = fs::read(open_warc(b.path()).unwrap())?;
    let refused = holder.follow(site, other, 0, &bytes).unwrap_err();
    let local = holder.prepare(
        CaptureRecord::new("https://example.com/local", 3, "r1"),
        None,
        None,
    )?;
    let conflict = holder.archive_group(&[local]).unwrap_err();
    assert!(!holder.is_broken(), "{refused}; {conflict}");
    for error in [refused, conflict] {
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        assert!(
            error
                .to_string()
                .contains("a different archive file is open for")
        );
    }
    assert_eq!(fs::read(open_warc(h.path()).unwrap())?, before);
    record_pages(&mut first, &[("/next", 1)]);
    let end = first.open_chunk(site).unwrap();
    let bytes = fs::read(first.seal()?.unwrap())?;
    holder.follow(site, end, open.end, &bytes[before.len()..])?;
    assert_eq!(fs::read(holder.seal_followed(site, end)?)?, bytes);
    drop(holder);
    assert_eq!(Store::open(h.path())?.verify()?, 2);
    assert_eq!(second.verify()?, 1);
    Ok(())
}

#[test]
fn two_sealed_ends_of_one_file_keep_each_capture_once_in_either_order() -> std::io::Result<()> {
    let source = test_peer::folder()?;
    let mut writer = Store::open(source.path())?;
    let site = "example.com";
    record_pages(&mut writer, &[("/one", 1), ("/two", 1)]);
    let short = writer.open_chunk(site).unwrap();
    record_pages(&mut writer, &[("/three", 1)]);
    let long = writer.open_chunk(site).unwrap();
    let bytes = fs::read(writer.seal()?.unwrap())?;
    for ends in [[short, long], [long, short]] {
        let home = test_peer::folder()?;
        for end in ends {
            let mut holder = Store::open(home.path())?;
            holder.receive_sealed(site, end, &bytes[..end.end as usize])?;
        }
        let holder = Store::open(home.path())?;
        let files = holder.sealed_chunks(site)?;
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].hash, ends[0].hash);
        assert_eq!(files[1].hash, ends[1].hash);
        assert_eq!(holder.verify()?, 3);
        assert_eq!(urls(&holder).len(), 3);
    }
    Ok(())
}

#[test]
fn a_damaged_file_does_not_hide_its_good_twin_from_another_day() -> std::io::Result<()> {
    let source = test_peer::folder()?;
    let mut writer = Store::open(source.path())?;
    let site = "example.com";
    record_pages(&mut writer, &[("/one", 1)]);
    let short = writer.open_chunk(site).unwrap();
    record_pages(&mut writer, &[("/two", 1)]);
    let long = writer.open_chunk(site).unwrap();
    let bytes = fs::read(writer.seal()?.unwrap())?;
    let home = test_peer::folder()?;
    let mut holder = Store::open(home.path())?;
    let day_before = owc_store::ArchiveChunk {
        id: short.id - 86_400_000_000_000,
        ..short
    };
    holder.receive_sealed(site, day_before, &bytes[..short.end as usize])?;
    holder.receive_sealed(site, long, &bytes)?;
    holder.take_seal(site, short)?;
    let files = holder.sealed_chunks(site)?;
    assert_eq!(files.len(), 2);
    let name = format!("{}.warc.gz", owc_store::hex(&short.hash));
    let mut twins = Vec::new();
    for day in fs::read_dir(home.path().join("archive"))? {
        twins.push(day?.path().join(&name));
    }
    twins.retain(|path| path.is_file());
    twins.sort();
    assert_eq!(twins.len(), 2);
    for path in &twins {
        let good = damage(path)?;
        let kept = owc_store::kept_file(home.path(), holder.segments(), path).unwrap();
        holder.report_damage(&kept, owc_store::Stamp::read(path).ok());
        let hashes = |files: &[owc_store::ArchiveChunk]| {
            let hashes = files.iter().map(|file| file.hash);
            hashes.collect::<std::collections::BTreeSet<_>>()
        };
        assert_eq!(hashes(&holder.sealed_chunks(site)?), hashes(&files));
        assert_eq!(
            holder.good_twin(site, path),
            twins.iter().find(|p| *p != path).cloned()
        );
        let copy = home.path().join("copy");
        fs::write(&copy, good)?;
        holder.mend(path, &copy)?;
    }
    Ok(())
}

#[test]
fn an_archive_with_only_damaged_files_stays_one_and_takes_a_good_file_back() -> std::io::Result<()>
{
    let source = test_peer::folder()?;
    let mut writer = Store::open(source.path())?;
    let site = "example.com";
    record_pages(&mut writer, &[("/one", 1)]);
    let bytes = fs::read(writer.seal()?.unwrap())?;
    let file = writer.sealed_chunks(site)?[0];
    let home = test_peer::folder()?;
    let mut holder = Store::open(home.path())?;
    holder.receive_sealed(site, file, &bytes)?;
    let path = holder.sealed_files(site)?.remove(0);
    fs::write(&path, b"short")?;
    let kept = owc_store::kept_file(home.path(), holder.segments(), &path).unwrap();
    holder.report_damage(&kept, owc_store::Stamp::read(&path).ok());
    holder.select_storage(site, false)?;
    assert!(!holder.transient(site));
    assert!(holder.receive_sealed(site, file, b"bad").is_err());
    assert_eq!(fs::read(&path)?, b"short");
    assert_eq!(holder.receive_sealed(site, file, &bytes)?, 5);
    assert_eq!(fs::read(&path)?, bytes);
    assert_eq!(holder.verify()?, 1);
    fs::remove_file(&path)?;
    holder.report_damage(&kept, None);
    assert!(holder.damaged(site));
    holder.receive_sealed(site, file, &bytes)?;
    assert_eq!((holder.damaged(site), holder.verify()?), (false, 1));
    Ok(())
}

fn page(store: &Store, path: &str, at: i64) -> std::io::Result<SignedCapture> {
    let url = format!("https://example.com/{path}");
    let mut record = CaptureRecord::new(&url, at, "r1");
    record.http_status = Some(200);
    record.format = Some("html".into());
    let body = b"<p>words</p>";
    store.prepare(record, Some(body), Some(body))
}

fn damage(path: &Path) -> std::io::Result<Vec<u8>> {
    let good = fs::read(path)?;
    let mut bytes = good.clone();
    bytes[20..60].iter_mut().for_each(|byte| *byte ^= 0xff);
    fs::write(path, bytes)?;
    Ok(good)
}

#[test]
fn a_repeat_that_cannot_be_checked_waits_for_the_repair_and_counts_once() -> std::io::Result<()> {
    let site = "example.com";
    for tables in [false, true] {
        for restart in [false, true] {
            let home = test_peer::folder()?;
            let source = test_peer::folder()?;
            let mut store = Store::open(home.path())?;
            let mut other = Store::open(source.path())?;
            let first = page(&store, "first", 5)?;
            store.archive_group(std::slice::from_ref(&first))?;
            let path = store.seal()?.unwrap();
            if tables {
                owc_store::build_missing_rows(home.path(), &Default::default())?;
            }
            other.archive_group(&[page(&other, "other", 1)?, first.clone()])?;
            let chunk = other.open_chunk(site).unwrap();
            let bytes = fs::read(other.seal()?.unwrap())?;
            let good = damage(&path)?;
            if restart {
                drop(store);
                store = Store::open(home.path())?;
            }
            let sent = store.archive_group(std::slice::from_ref(&first));
            store.seal_site(site)?;
            let received = store.receive_sealed(site, chunk, &bytes);
            for arrived in [sent.map(|_| ()), received.map(|_| ())] {
                let refused = arrived.is_err_and(|error| owc_store::is_unchecked(&error));
                assert_eq!(refused, !tables, "restart {restart}");
            }
            assert_eq!(store.refuses(site), !tables);
            let later = store.archive_group(&[page(&other, "later", 9)?]);
            assert_eq!(later.is_ok(), tables || !restart);
            let known = 1 + u64::from(tables) + u64::from(later.is_ok());

            let copy = home.path().join("copy");
            fs::write(&copy, &good)?;
            store.mend(&path, &copy)?;
            assert!(!store.refuses(site) && !store.damaged(site));
            assert_eq!(store.verify()?, known);
            store.archive_group(std::slice::from_ref(&first))?;
            store.seal_site(site)?;
            store.receive_sealed(site, chunk, &bytes)?;
            drop(store);
            owc_store::build_missing_rows(home.path(), &Default::default())?;
            let store = Store::open(home.path())?;
            let expected = 2 + u64::from(later.is_ok());
            assert_eq!(store.verify()?, expected);
            let (view, _) = owc_store::ReadView::open(home.path(), Segment::from_key(site), None)?;
            assert_eq!((view.ready, view.committed), (expected, expected));
        }
    }
    Ok(())
}

#[test]
fn a_chunk_shortened_to_one_that_is_already_here_counts_as_one_file() -> std::io::Result<()> {
    let source = test_peer::folder()?;
    let mut writer = Store::open(source.path())?;
    let site = "example.com";
    record_pages(&mut writer, &[("/one", 1), ("/two", 1)]);
    let short = writer.open_chunk(site).unwrap();
    record_pages(&mut writer, &[("/three", 1)]);
    let long = writer.open_chunk(site).unwrap();
    let bytes = fs::read(writer.seal()?.unwrap())?;
    for indexing in [false, true] {
        let home = test_peer::folder()?;
        let mut holder = Store::open(home.path())?;
        holder.receive_sealed(site, long, &bytes)?;
        holder.receive_sealed(site, short, &bytes[..short.end as usize])?;
        holder.take_seal(site, short)?;
        drop(holder);
        let mut holder = Store::open(home.path())?;
        let files = holder.sealed_chunks(site)?;
        let hashes: std::collections::BTreeSet<_> = files.iter().map(|file| file.hash).collect();
        assert_eq!((files.len(), hashes.len()), (2, 2));
        assert_eq!(holder.verify()?, 3);
        if indexing {
            owc_store::build_missing_rows(home.path(), &Default::default())?;
            holder.retain_index(site, &files)?;
            assert!(holder.drop_inputs(site, |file| file.hash == short.hash)? > 0);
            assert_eq!(holder.sealed_chunks(site)?.len(), 1);
            assert_eq!(holder.known_inputs(site)?.len(), 2);
            assert!(holder.drop_inputs(site, |_| true)? > 0);
        } else {
            assert!(holder.let_go(site, &files)? > 0);
        }
        assert!(holder.sealed_chunks(site)?.is_empty());
    }
    Ok(())
}

#[test]
fn a_capture_saved_again_after_its_chunk_was_sealed_does_not_stop_the_segment()
-> std::io::Result<()> {
    let home = test_peer::folder()?;
    let site = "example.com";
    let mut store = Store::open(home.path())?;
    let mut page = CaptureRecord::new("https://example.com/", 1, "r1");
    page.http_status = Some(200);
    let page = store.prepare(page, Some(b"page"), None)?;
    for _ in 0..3 {
        store.archive_group(std::slice::from_ref(&page))?;
        store.seal_site(site)?;
    }
    assert_eq!(store.sealed_chunks(site)?.len(), 2);
    record_pages(&mut store, &[("/next", 2)]);
    store.seal_site(site)?;
    drop(store);
    let store = Store::open(home.path())?;
    assert_eq!((store.sealed_chunks(site)?.len(), store.verify()?), (3, 2));
    Ok(())
}

#[test]
fn takeover_checks_the_boundary_and_keeps_the_suffix_once() -> std::io::Result<()> {
    let a = test_peer::folder()?;
    let c = test_peer::folder()?;
    let mut source = Store::open(a.path())?;
    let mut copy = Store::open(c.path())?;
    let site = "example.com";
    record_pages(&mut source, &[("/one", 1)]);
    let prefix = source.open_chunk(site).unwrap();
    record_pages(&mut source, &[("/two", 2), ("/three", 3)]);
    let full = source.open_chunk(site).unwrap();
    let bytes = fs::read(open_warc(a.path()).unwrap())?;
    copy.follow(site, full, 0, &bytes)?;
    let mut bad = prefix;
    bad.hash[0] ^= 1;
    assert!(copy.take_seal(site, bad).is_err());
    bad.end -= 1;
    bad.hash = *blake3::hash(&bytes[..bad.end as usize]).as_bytes();
    assert!(copy.take_seal(site, bad).is_err());
    assert_eq!(copy.open_chunk(site), Some(full));
    let day = chrono::DateTime::from_timestamp_nanos(full.id as i64).date_naive();
    let dir = c.path().join("archive").join(day.to_string());
    let path = |hash| dir.join(format!("{}.warc.gz", blake3::Hash::from_bytes(hash)));
    let tail = &bytes[prefix.end as usize..];
    let suffix = *blake3::hash(tail).as_bytes();
    fs::create_dir_all(path(prefix.hash))?;
    assert!(copy.take_seal(site, prefix).is_err());
    assert!(copy.is_broken());
    assert_eq!(fs::read(path(suffix))?, tail);
    assert_eq!(fs::read(path(full.hash))?, bytes);
    drop(copy);
    fs::remove_dir(path(prefix.hash))?;
    let copy = Store::open(c.path())?;
    assert_eq!(copy.verify()?, 3);
    assert_eq!(urls(&copy), urls(&source));
    let files = copy.sealed_chunks(site)?;
    assert_eq!(files.len(), 2);
    assert!(files.contains(&prefix));
    let suffix = files.iter().find(|f| f.id != prefix.id).unwrap();
    assert_eq!(
        suffix.hash,
        *blake3::hash(&bytes[prefix.end as usize..]).as_bytes()
    );
    for file in copy.sealed_files(site)? {
        let raw = fs::read(&file)?;
        assert_eq!(
            file.file_name().unwrap().to_str().unwrap(),
            format!("{}.warc.gz", blake3::hash(&raw))
        );
    }
    Ok(())
}

#[test]
fn a_takeover_keeps_the_writers_own_captures_and_counts_each_once() -> std::io::Result<()> {
    let site = "example.com";
    for confirmed in [0, 1] {
        for received in [0, 2, 3] {
            let home = test_peer::folder()?;
            let mut writer = Store::open(home.path())?;
            let mut ends = Vec::new();
            for path in ["/one", "/two", "/three"] {
                record_pages(&mut writer, &[(path, 1)]);
                ends.push(writer.open_chunk(site).unwrap());
            }
            let bytes = fs::read(writer.seal()?.unwrap())?;
            let end = |count: usize| ends[..count].last().map_or(0, |file| file.end);
            let part = |id, bytes: &[u8]| owc_store::ArchiveChunk {
                id,
                end: bytes.len() as u64,
                hash: *blake3::hash(bytes).as_bytes(),
            };
            let id = ends[0].id;
            let start = end(confirmed) as usize;
            if received > 0 {
                let copy = &bytes[start..end(received) as usize];
                writer.receive_sealed(site, part(id + 1, copy), copy)?;
            }
            writer.take_seal(site, part(id, &bytes[..start]))?;
            drop(writer);
            let writer = Store::open(home.path())?;
            assert_eq!(writer.verify()?, 3);
            let mut kept = urls(&writer);
            kept.sort();
            assert_eq!(
                kept,
                ["one", "three", "two"].map(|path| format!("https://example.com/{path}"))
            );
            let own = part(id, &bytes[start..]).hash;
            let files = writer.sealed_chunks(site)?;
            assert!(files.iter().any(|file| file.hash == own));
        }
    }
    Ok(())
}

#[test]
fn receive_sealed_ignores_an_already_sealed_chunk_without_breaking_the_store() -> std::io::Result<()>
{
    let home = test_peer::folder()?;
    let mut store = Store::open(home.path())?;
    let site = "example.com";
    record_pages(&mut store, &[("/one", 1)]);
    let file = store.open_chunk(site).unwrap();
    let sealed = store.seal()?.unwrap();
    let bytes = fs::read(&sealed)?;
    store.receive_sealed(site, file, &bytes)?;
    assert!(!store.is_broken());
    assert!(open_warc(home.path()).is_none());
    assert_eq!(store.sealed_chunks(site)?, [file]);
    drop(store);
    assert_eq!(Store::open(home.path())?.verify()?, 1);
    Ok(())
}

#[test]
fn a_browser_capture_keeps_rendered_html_without_decompressing_gzip_headers() -> std::io::Result<()>
{
    use flate2::{Compression, write::GzEncoder};
    use owc_store::{SignedCapture, header};
    use std::io::Write;

    let a = test_peer::folder()?;
    let b = test_peer::folder()?;
    let fetcher = Store::open(a.path())?;
    let mut receiver = Store::open(b.path())?;
    let html = "<!doctype html><h1>Café</h1>".as_bytes();
    let mut record = CaptureRecord::new("https://example.com/rendered", 1, "crawl-1");
    record.fetch_method = "browser".to_owned();
    record.fetch_browser = Some("HeadlessChrome/159.0.8154.112".to_owned());
    record.http_status = Some(200);
    record.media_type = Some("text/html".to_owned());
    record.format = Some("html".to_owned());
    record.response_headers = vec![
        header(b"content-encoding", b"gzip"),
        header(b"content-type", b"text/html; charset=windows-1252"),
    ];

    let mut gzip = GzEncoder::new(Vec::new(), Compression::fast());
    gzip.write_all(html)?;
    let compressed = gzip.finish()?;
    assert!(
        fetcher
            .prepare(record.clone(), Some(&compressed), Some(html))
            .is_err()
    );

    let prepared = fetcher.prepare(record, Some(html), Some(html))?;
    let received = SignedCapture::from_peer(
        fetcher.peer(),
        prepared.encoded().to_vec(),
        *prepared.signature(),
        html.to_vec().into(),
        Some((prepared.id(), html.len())),
    )?;
    receiver.archive_group(&[received])?;
    let sealed = receiver.seal()?.unwrap();
    drop(receiver);

    let receiver = Store::open(b.path())?;
    assert_eq!(receiver.verify()?, 1);
    let captures = receiver.captures(&segment())?;
    assert_eq!(captures.len(), 1);
    assert_eq!(captures[0].record.fetch_method, "browser");
    assert_eq!(
        captures[0].record.fetch_browser.as_deref(),
        Some("HeadlessChrome/159.0.8154.112")
    );
    assert_eq!(captures[0].document.as_deref(), Some(html));
    let readable = owc_store::readable(&captures[0].record, captures[0].document.as_deref())
        .expect("browser HTML is readable");
    assert_eq!(
        readable.content_type.as_deref(),
        Some("text/html; charset=utf-8")
    );

    let raw = fs::read(&sealed)?;
    let mut seen = 0;
    owc_store::read_warc(&sealed, |stored, span| {
        seen += 1;
        assert_eq!(stored.record.fetch_method, "browser");
        assert_eq!(
            stored.record.fetch_browser.as_deref(),
            Some("HeadlessChrome/159.0.8154.112")
        );
        assert_eq!(stored.document.as_deref(), Some(html));
        let signed = owc_store::signed_capture(
            &raw[span.start as usize..span.end as usize],
            stored.capture_id,
        )?;
        assert_eq!(signed.record(), &stored.record);
        assert_eq!(signed.body(), html);
        Ok(())
    })?;
    assert_eq!(seen, 1);
    Ok(())
}

#[test]
fn invalid_fetch_method_and_browser_combinations_are_rejected() -> std::io::Result<()> {
    use owc_store::SignedCapture;

    let dir = test_peer::folder()?;
    let store = Store::open(dir.path())?;
    let key = owc_keys::load(dir.path())?;
    let fleet = owc_keys::FleetSecret::load(dir.path())?.bind(key.public());
    let body = b"<p>ok</p>";
    let cases = [
        ("browser", None),
        ("browser", Some("")),
        ("browser", Some("   ")),
        ("browser", Some("HeadlessChrome/159\n")),
        ("http", Some("HeadlessChrome/159.0.8154.112")),
        ("ftp", None),
        ("ftp", Some("HeadlessChrome/159.0.8154.112")),
    ];
    for (method, browser) in cases {
        let mut record = CaptureRecord::new("https://example.com/", 1, "crawl-1");
        record.fetch_method = method.to_owned();
        record.fetch_browser = browser.map(str::to_owned);
        record.http_status = Some(200);
        assert!(
            store
                .prepare(record.clone(), Some(body), Some(body))
                .is_err(),
            "prepare accepted ({method}, {browser:?})"
        );

        record.version = 2;
        record.peer = (*key.public().as_bytes()).into();
        record.fleet_id = (*fleet.fleet_id.as_bytes()).into();
        record.network_id = fleet.network_id.into();
        record.fleet_signature = fleet.signature.to_bytes().into();
        record.byte_length = Some(body.len() as u64);
        record.body_sha256 = Some(owc_store::record::sha256(body).into());
        record.fingerprint = Some(owc_store::record::sha256(body).into());
        let encoded = record.encode();
        let signature = key
            .sign(&owc_store::record::signed_message(&encoded))
            .to_bytes();
        assert!(
            SignedCapture::from_peer(
                key.public(),
                encoded,
                signature,
                body.as_slice().into(),
                None
            )
            .is_err(),
            "from_peer accepted ({method}, {browser:?})"
        );
    }
    Ok(())
}

fn damage_file(path: &Path, tail: &[u8]) -> Vec<u8> {
    let mut bytes = fs::read(path).unwrap();
    let at = bytes.len() / 2;
    bytes[at] ^= 1;
    bytes.extend_from_slice(tail);
    fs::write(path, &bytes).unwrap();
    bytes
}

#[test]
fn a_damaged_sealed_warc_does_not_block_startup_or_the_next_capture() {
    for built in [false, true] {
        let dir = test_peer::folder().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        record_pages(&mut store, &[("/a", 12)]);
        let file = store.seal().unwrap().unwrap();
        drop(store);
        if built {
            owc_store::build_missing_rows(dir.path(), &AtomicBool::new(false)).unwrap();
        }
        let damaged = damage_file(&file, &[]);
        let mut store = Store::open(dir.path()).unwrap();
        record_pages(&mut store, &[("/b", 12)]);
        assert_eq!(fs::read(&file).unwrap(), damaged);
    }
}

#[test]
fn a_damaged_open_warc_with_a_torn_tail_pauses_only_its_own_site() {
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 12)]);
    drop(store);
    let file = open_warc(dir.path()).unwrap();
    let damaged = damage_file(&file, b"torn");
    let mut store = Store::open(dir.path()).unwrap();
    assert!(
        store
            .record_response(
                &segment(),
                CaptureRecord::new("https://example.com/b", 2, "r1"),
                None,
                None
            )
            .is_err()
    );
    let other = Segment::from_key("other.test");
    store
        .record_response(
            &other,
            CaptureRecord::new("https://other.test/", 2, "r1"),
            None,
            None,
        )
        .unwrap();
    store.seal_site("other.test").unwrap();
    drop(store);
    assert_eq!(
        Store::open(dir.path())
            .unwrap()
            .records(&other)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(fs::read(&file).unwrap(), damaged);
}

#[test]
fn confirming_the_readable_files_cannot_retire_a_site_with_a_damaged_copy() {
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let site = "example.com";
    record_pages(&mut store, &[("/a", 12)]);
    let file = store.seal().unwrap().unwrap();
    let original = fs::read(&file).unwrap();
    record_pages(&mut store, &[("/b", 12)]);
    let good = store.seal().unwrap().unwrap();
    let damaged = damage_file(&file, &[]);
    assert!(store.verify().is_err());
    let confirmed = store.sealed_chunks(site).unwrap();
    assert_eq!(confirmed.len(), 1);
    assert_eq!(store.sealed_files(site).unwrap(), [good]);
    assert_eq!(store.let_go(site, &confirmed).unwrap(), 0);
    assert!(store.delete_sealed_files(site).is_err());
    assert_eq!(fs::read(&file).unwrap(), damaged);
    let replacement = dir.path().join("replacement");
    fs::write(&replacement, b"also damaged").unwrap();
    fs::rename(&replacement, &file).unwrap();
    assert_eq!(store.sealed_chunks(site).unwrap(), confirmed);
    fs::write(&replacement, original).unwrap();
    fs::rename(replacement, file).unwrap();
    assert_eq!(store.sealed_chunks(site).unwrap().len(), 2);
}

#[test]
fn a_replay_check_knows_published_ids_and_refuses_what_a_damaged_original_may_hold() {
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let capture = |n| {
        store
            .prepare(
                CaptureRecord::new(&format!("https://example.com/{n}"), n, "r1"),
                None,
                None,
            )
            .unwrap()
    };
    let captures = (0..4).map(capture).collect::<Vec<_>>();
    store.archive_group(&captures[..1]).unwrap();
    let published = store.seal().unwrap().unwrap();
    owc_store::build_missing_rows(dir.path(), &AtomicBool::new(false)).unwrap();
    store.archive_group(&captures[1..2]).unwrap();
    let unpublished = store.seal().unwrap().unwrap();
    store.archive_group(&captures[2..3]).unwrap();
    store.seal().unwrap();
    drop(store);
    let first = damage_file(&published, &[]);
    let second = damage_file(&unpublished, &[]);
    let mut store = Store::open(dir.path()).unwrap();
    let saved = store
        .archive_group(&[captures[0].clone(), captures[2].clone()])
        .unwrap();
    assert_eq!(saved.iter().map(|s| s.sequence).collect::<Vec<_>>(), [0, 0]);
    for hidden in &captures[1..] {
        let sent = store.archive_group(std::slice::from_ref(hidden));
        let known = hidden.id() == captures[2].id();
        assert_eq!(
            sent.map(drop).map_err(|e| owc_store::is_unchecked(&e)),
            if known { Ok(()) } else { Err(true) }
        );
    }
    assert_eq!(fs::read(published).unwrap(), first);
    assert_eq!(fs::read(unpublished).unwrap(), second);
}

#[test]
fn finding_damage_while_writing_stops_appends_and_sealing_for_that_site_only() {
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 12)]);
    let file = open_warc(dir.path()).unwrap();
    let damaged = damage_file(&file, &[]);
    assert!(store.verify().is_err());
    assert!(store.open_bytes("example.com").unwrap().is_none());
    assert!(
        store
            .record_response(
                &segment(),
                CaptureRecord::new("https://example.com/b", 2, "r1"),
                None,
                None
            )
            .is_err()
    );
    store
        .record_response(
            &Segment::from_key("other.test"),
            CaptureRecord::new("https://other.test/", 2, "r1"),
            None,
            None,
        )
        .unwrap();
    assert!(store.seal().unwrap().is_some());
    assert!(store.seal().unwrap().is_none());
    assert_eq!(store.sealed_chunks("other.test").unwrap().len(), 1);
    assert_eq!(fs::read(file).unwrap(), damaged);
}

#[test]
fn a_damaged_writer_record_pauses_the_site_named_by_its_checkpoint() {
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 12)]);
    let chunk = store.open_chunk("example.com").unwrap();
    drop(store);
    let file = dir.path().join(format!("archive/writer-{}", chunk.id));
    let damaged = damage_file(&file, &[]);
    let store = Store::open(dir.path()).unwrap();
    assert!(
        store
            .paused("example.com")
            .unwrap()
            .contains(&format!("writer-{}", chunk.id))
    );
    assert!(store.open_bytes("example.com").unwrap().is_none());
    assert_eq!(fs::read(file).unwrap(), damaged);
}

#[test]
fn a_missing_site_folder_does_not_stop_building_other_sites_rows_or_text() {
    let dir = test_peer::folder().unwrap();
    let root = dir.path();
    let mut store = Store::open(root).unwrap();
    let stop = AtomicBool::new(false);
    record_pages(&mut store, &[("/a", 12)]);
    store.seal().unwrap();
    owc_store::build_missing_rows(root, &stop).unwrap();
    let missing = segment_dir(root);
    fs::remove_dir_all(&missing).unwrap();
    let other = Segment::from_key("other.test");
    let mut record = CaptureRecord::new("https://other.test/", 2, "r1");
    record.format = Some("html".into());
    record.http_status = Some(200);
    store
        .record_response(&other, record, Some(b"hello"), Some(b"hello"))
        .unwrap();
    drop(store);
    let mut store = Store::open(root).unwrap();
    let readers = owc_store::Readers::new();
    store.track_publications(readers.clone());
    assert!(owc_store::build_missing_rows(root, &stop).is_err());
    assert_eq!(
        owc_store::ReadView::open(root, other.clone(), None)
            .unwrap()
            .0
            .ready,
        1
    );
    assert!(owc_store::build_missing_text(root, &readers, &stop).is_err());
    assert_eq!(readers.enter().text_processed(&other).unwrap(), 1);
    assert!(store.damaged("example.com"));
    assert!(!store.damaged("other.test"));
    assert!(owc_store::snapshot(root).is_err());
}

#[test]
fn a_wrong_offset_does_not_disqualify_a_good_sealed_warc() {
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 12)]);
    let file = store.seal().unwrap().unwrap();
    let offsets = &files(dir.path(), "open-")[0];
    let mut bytes = fs::read(offsets).unwrap();
    bytes[8] ^= 1;
    fs::write(offsets, bytes).unwrap();
    assert!(store.verify().is_err());
    assert_eq!(
        store.damaged_files(),
        [("example.com".into(), offsets.display().to_string())]
    );
    assert_eq!(store.sealed_files("example.com").unwrap(), [file]);
}

#[test]
fn an_open_warc_path_that_is_a_directory_pauses_only_its_site() {
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 12)]);
    drop(store);
    let path = open_warc(dir.path()).unwrap();
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    let store = Store::open(dir.path()).unwrap();
    assert!(
        store
            .paused("example.com")
            .unwrap()
            .contains(path.to_str().unwrap())
    );
    assert!(!store.is_broken());
    assert!(path.is_dir());
}

#[test]
fn a_broken_site_folder_cannot_stop_another_sites_overdue_warc_from_sealing() {
    for restart in [true, false] {
        let dir = test_peer::folder().unwrap();
        let now = Arc::new(AtomicU64::new(1234));
        let open = || {
            let clock = now.clone();
            Store::open_with(
                dir.path(),
                ArchivePolicy {
                    now: Box::new(move || {
                        UNIX_EPOCH + Duration::from_secs(clock.load(Ordering::Relaxed))
                    }),
                    ..Default::default()
                },
            )
            .unwrap()
        };
        let mut store = open();
        record_pages(&mut store, &[("/a", 12)]);
        let file = open_warc(dir.path()).unwrap();
        let before = fs::read(&file).unwrap();
        let other = Segment::from_key("other.test");
        store
            .record_response(
                &other,
                CaptureRecord::new("https://other.test/", 2, "r1"),
                None,
                None,
            )
            .unwrap();
        let pieces = dir.path().join("locations/pieces");
        fs::create_dir_all(&pieces).unwrap();
        let path = pieces.join(blake3::hash(b"example.com").to_hex().as_str());
        fs::write(&path, b"broken").unwrap();
        now.store(3600, Ordering::Relaxed);
        if restart {
            drop(store);
            store = open();
        } else {
            store.seal_due().unwrap();
        }
        assert_eq!(store.sealed_chunks("other.test").unwrap().len(), 1);
        assert!(
            store
                .paused("example.com")
                .unwrap()
                .contains(path.to_str().unwrap())
        );
        assert!(!store.is_broken());
        assert_eq!(fs::read(&file).unwrap(), before);
        assert_eq!(fs::read(path).unwrap(), b"broken");
    }
}

#[cfg(unix)]
#[test]
fn failure_to_open_an_existing_warc_only_affects_its_site() {
    use std::os::unix::fs::PermissionsExt;
    for missing in [true, false] {
        let dir = test_peer::folder().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        record_pages(&mut store, &[("/a", 1)]);
        let path = open_warc(dir.path()).unwrap();
        if missing {
            fs::remove_file(&path).unwrap();
        } else {
            fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap();
        }
        let record = CaptureRecord::new("https://example.com/b", 2, "r1");
        assert!(
            store
                .record_response(&segment(), record, None, None)
                .is_err()
        );
        assert!(!store.is_broken());
        assert_eq!(store.paused("example.com").is_some(), missing);
        let record = CaptureRecord::new("https://other.test/c", 3, "r1");
        store
            .record_response(&Segment::from_key("other.test"), record, None, None)
            .unwrap();
        if !missing {
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
            record_pages(&mut store, &[("/d", 1)]);
            assert_eq!(urls(&store).len(), 2);
        }
    }
}

#[cfg(unix)]
#[test]
fn temporary_read_errors_leave_no_damage_warning() {
    use std::os::unix::fs::PermissionsExt;
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 1)]);
    let id = store.open_chunk("example.com").unwrap().id;
    let warc = store.seal().unwrap().unwrap();
    for file in [dir.path().join("locations").join(id.to_string()), warc] {
        fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
        assert!(store.captures(&segment()).is_err());
        assert!(!store.damaged("example.com"));
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(urls(&store).len(), 1);
    }
}

#[test]
fn a_missing_open_warc_cannot_publish_a_location_or_stop_other_sites_sealing() {
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 1)]);
    let id = store.open_chunk("example.com").unwrap().id;
    fs::remove_file(open_warc(dir.path()).unwrap()).unwrap();
    assert!(store.seal().is_err());
    assert!(!store.is_broken());
    assert!(store.paused("example.com").is_some());
    assert!(!dir.path().join("locations").join(id.to_string()).exists());
    store
        .record_response(
            &Segment::from_key("other.test"),
            CaptureRecord::new("https://other.test/", 1, "r1"),
            None,
            None,
        )
        .unwrap();
    assert!(store.seal().unwrap().is_some());
}
