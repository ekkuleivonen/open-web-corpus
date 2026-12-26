use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use crate::search::TextView;

#[derive(Clone, Debug, PartialEq)]
struct Fault {
    site: String,
    stamp: Option<crate::Stamp>,
    offsets: Option<(PathBuf, crate::Stamp)>,
}

#[derive(Debug, Default)]
struct Files {
    damaged: BTreeMap<PathBuf, Fault>,
    checked: BTreeMap<PathBuf, crate::Stamp>,
}

#[derive(Debug, Default)]
pub(crate) struct Damage {
    files: Arc<Mutex<Files>>,
    locked: bool,
}

fn sealed_hash(path: &Path) -> Option<blake3::Hash> {
    let name = path.file_name()?.to_str()?.strip_suffix(".warc.gz")?;
    blake3::Hash::from_hex(name).ok()
}

#[cfg(test)]
thread_local! {static HASHES: std::cell::Cell<usize>=const {std::cell::Cell::new(0)};}

impl Damage {
    pub fn under_store_lock(&self) -> Arc<Self> {
        Arc::new(Self {
            files: self.files.clone(),
            locked: true,
        })
    }

    pub fn record(&self, site: &str, path: &Path, stamp: crate::Stamp) {
        self.record_file(site, path, Some(stamp));
    }

    pub fn record_file(&self, site: &str, path: &Path, stamp: Option<crate::Stamp>) {
        self.files.lock().unwrap().damaged.insert(
            path.into(),
            Fault {
                site: site.into(),
                stamp,
                offsets: None,
            },
        );
    }

    pub fn clear(&self, path: &Path) -> bool {
        self.files.lock().unwrap().damaged.remove(path).is_some()
    }

    pub fn contains(&self, path: &Path) -> bool {
        self.check(path, || None)
    }

    fn matches_hash(
        &self,
        path: &Path,
        stamp: &crate::Stamp,
        expected: blake3::Hash,
    ) -> std::io::Result<bool> {
        if self.files.lock().unwrap().checked.get(path) == Some(stamp) {
            return Ok(true);
        }
        debug_assert!(!self.locked);
        #[cfg(test)]
        HASHES.set(HASHES.get() + 1);
        let hash = blake3::Hasher::new()
            .update_reader(std::fs::File::open(path)?)?
            .finalize();
        if crate::Stamp::read(path)? != *stamp {
            return Err(std::io::Error::other("archive changed during verification"));
        }
        if hash != expected {
            return Ok(false);
        }
        self.files
            .lock()
            .unwrap()
            .checked
            .insert(path.into(), stamp.clone());
        Ok(true)
    }

    pub fn failed_read(
        &self,
        site: &str,
        path: &Path,
        stamp: crate::Stamp,
        offsets: &Path,
    ) -> std::io::Result<bool> {
        let Some(hash) = sealed_hash(path) else {
            self.record(site, path, stamp);
            return Ok(false);
        };
        if self.contains(path) {
            return Ok(false);
        }
        if self.locked {
            let mut files = self.files.lock().unwrap();
            if files.checked.get(path) != Some(&stamp) {
                let offsets = crate::Stamp::read(offsets)
                    .ok()
                    .map(|s| (offsets.to_owned(), s));
                files.damaged.entry(path.into()).or_insert_with(|| Fault {
                    site: site.into(),
                    stamp: Some(stamp),
                    offsets,
                });
                return Ok(false);
            }
        } else if !self.matches_hash(path, &stamp, hash)? {
            self.record(site, path, stamp);
            return Ok(false);
        }
        self.record_file(site, offsets, crate::Stamp::read(offsets).ok());
        Ok(true)
    }

    pub fn check(&self, path: &Path, expected: impl FnOnce() -> Option<blake3::Hash>) -> bool {
        let Some(saved) = self.files.lock().unwrap().damaged.get(path).cloned() else {
            return false;
        };
        let Ok(now) = crate::Stamp::read(path) else {
            return true;
        };
        let same = Some(&now) == saved.stamp.as_ref();
        if same && saved.offsets.is_none() {
            return true;
        }
        let valid = if let Some(hash) = sealed_hash(path).or_else(expected) {
            if self.locked {
                return true;
            }
            let Ok(valid) = self.matches_hash(path, &now, hash) else {
                return true;
            };
            valid
        } else if path.to_string_lossy().ends_with(".warc.gz") {
            return true;
        } else {
            !path.parent().is_some_and(|dir| dir.ends_with("locations")) || now.size() == 32
        };
        let mut files = self.files.lock().unwrap();
        let Some(fault) = files.damaged.get_mut(path) else {
            return false;
        };
        if *fault != saved {
            return true;
        }
        if valid {
            files.damaged.remove(path);
            if same && let Some((offsets, stamp)) = saved.offsets {
                files.damaged.insert(
                    offsets,
                    Fault {
                        site: saved.site,
                        stamp: Some(stamp),
                        offsets: None,
                    },
                );
            }
        } else {
            fault.stamp = Some(now);
            fault.offsets = None;
        }
        !valid
    }

    pub fn files(&self) -> Vec<(String, PathBuf)> {
        let mut files: Vec<_> = self
            .files
            .lock()
            .unwrap()
            .damaged
            .iter()
            .map(|(path, fault)| (fault.site.clone(), path.clone()))
            .collect();
        files.retain(|(_, path)| self.contains(path));
        files
    }

    pub fn at(&self, site: &str) -> bool {
        let paths: Vec<_> = self
            .files
            .lock()
            .unwrap()
            .damaged
            .iter()
            .filter(|(_, fault)| fault.site == site)
            .map(|(path, _)| path.clone())
            .collect();
        paths.iter().any(|path| self.contains(path))
    }
}

#[derive(Debug, PartialEq)]
pub(crate) enum BuildError {
    Segment(String),
    Store(String),
}

#[derive(Debug, Default)]
struct State {
    last: u64,
    active: BTreeSet<u64>,
    pinned: BTreeMap<PathBuf, usize>,
    wake: Option<Sender<()>>,
    waiting_on: Option<u64>,
    paused: bool,
    build_error: Option<BuildError>,
    publication: u64,
    text: Option<Result<TextView, String>>,
    text_suspect: bool,
}

impl State {
    fn clear_of(&self, cutoff: u64) -> bool {
        self.active.first().is_none_or(|&oldest| oldest > cutoff)
    }
}

#[derive(Debug, Default)]
pub struct Readers {
    pub(crate) damage: Arc<Damage>,
    state: Mutex<State>,
    resumed: Condvar,
}

#[derive(Debug)]
pub struct ReaderGuard {
    readers: Arc<Readers>,
    number: u64,
    text: Option<Result<TextView, String>>,
    retained: Mutex<Vec<Arc<FilePin>>>,
}

#[derive(Debug)]
pub struct FilePin {
    readers: Arc<Readers>,
    paths: Vec<PathBuf>,
}

impl Drop for FilePin {
    fn drop(&mut self) {
        let mut state = self.readers.state();
        for path in &self.paths {
            let count = state.pinned.get_mut(path).unwrap();
            *count -= 1;
            if *count == 0 {
                state.pinned.remove(path);
            }
        }
        if state.pinned.is_empty() {
            self.readers.resumed.notify_all();
        }
        if let Some(wake) = &state.wake {
            let _ = wake.send(());
        }
    }
}

pub struct Pause {
    readers: Arc<Readers>,
}

fn opened(text: Option<Result<TextView, String>>) -> Result<TextView, String> {
    text.unwrap_or_else(|| Err("the text index is not open yet".into()))
}

impl Readers {
    pub fn check_replacements(&self, open_hash: impl Fn(u64) -> Option<[u8; 32]>) {
        let paths: Vec<_> = self
            .damage
            .files
            .lock()
            .unwrap()
            .damaged
            .keys()
            .filter(|path| path.extension().is_some_and(|ext| ext == "gz"))
            .cloned()
            .collect();
        for path in paths {
            let id = path
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(|s| s.strip_prefix("open-"))
                .and_then(|s| s.strip_suffix(".warc.gz"))
                .and_then(|s| s.parse().ok());
            self.damage
                .check(&path, || id.and_then(&open_hash).map(Into::into));
        }
    }

    pub fn new() -> Arc<Readers> {
        Arc::new(Readers::default())
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn enter(self: &Arc<Self>) -> Arc<ReaderGuard> {
        let mut state = self.state();
        state.last += 1;
        let number = state.last;
        state.active.insert(number);
        Arc::new(ReaderGuard {
            readers: Arc::clone(self),
            number,
            text: state.text.clone(),
            retained: Mutex::default(),
        })
    }

    pub fn wait_until_free(&self) {
        let mut state = self.state();
        while !state.active.is_empty() || !state.pinned.is_empty() {
            state = self
                .resumed
                .wait(state)
                .unwrap_or_else(|poison| poison.into_inner());
        }
    }

    pub(crate) fn while_free<T>(&self, work: impl FnOnce() -> T) -> Option<T> {
        let state = self.state();
        (state.active.is_empty() && state.pinned.is_empty()).then(work)
    }

    pub(crate) fn set_build_error(&self, error: Option<BuildError>) {
        let mut state = self.state();
        if state.build_error != error {
            state.build_error = error;
            state.publication += 1;
            self.resumed.notify_all();
        }
    }

    pub(crate) fn published(&self) {
        self.state().publication += 1;
        self.resumed.notify_all();
    }

    pub fn wait_for_rows<T>(
        &self,
        mut read: impl FnMut() -> std::io::Result<Option<T>>,
    ) -> std::io::Result<T> {
        loop {
            let before = self.state().publication;
            self.check_all_rows().map_err(std::io::Error::other)?;
            if let Some(value) = read()? {
                return Ok(value);
            }
            let mut state = self.state();
            while state.publication == before {
                if state.wake.is_none() {
                    return Err(std::io::Error::other("rows builder stopped"));
                }
                state = self.resumed.wait(state).unwrap_or_else(|e| e.into_inner());
            }
        }
    }

    pub(crate) fn publication(&self) -> u64 {
        self.state().publication
    }

    pub(crate) fn wait_for_publication(&self, before: u64, stop: &AtomicBool) {
        let mut state = self.state();
        while state.publication == before && !stop.load(Ordering::Relaxed) {
            state = self.resumed.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }

    pub(crate) fn open_text(&self) -> Option<Result<TextView, String>> {
        self.state().text.clone()
    }

    pub(crate) fn publish_text(&self, text: Result<TextView, String>) {
        self.state().text = Some(text);
    }

    pub(crate) fn suspect_text(&self) {
        self.state().text_suspect = true;
        self.published();
    }

    pub(crate) fn take_text_suspicion(&self) -> bool {
        std::mem::take(&mut self.state().text_suspect)
    }

    pub(crate) fn builder_stopped(&self) {
        self.state().wake = None;
        self.published();
    }

    pub fn check_rows(&self) -> Result<(), String> {
        if let Some(BuildError::Store(error)) = &self.state().build_error {
            return Err(format!("could not build parsed rows: {error}"));
        }
        Ok(())
    }

    pub fn check_all_rows(&self) -> Result<(), String> {
        match &self.state().build_error {
            Some(BuildError::Store(error) | BuildError::Segment(error)) => {
                Err(format!("could not build parsed rows: {error}"))
            }
            None => Ok(()),
        }
    }

    pub fn pause(self: &Arc<Self>) -> Pause {
        self.state().paused = true;
        Pause {
            readers: Arc::clone(self),
        }
    }

    pub fn wait_while_paused(&self) {
        let mut state = self.state();
        while state.paused {
            state = self
                .resumed
                .wait(state)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }

    pub fn last_entered(&self) -> u64 {
        self.state().last
    }

    pub fn clear_of(&self, cutoff: u64) -> bool {
        self.state().clear_of(cutoff)
    }

    pub fn unused(&self, path: &Path, cutoff: u64) -> bool {
        let state = self.state();
        state.clear_of(cutoff) && !state.pinned.contains_key(path)
    }

    pub(crate) fn wait_for(&self, retired: &std::collections::HashMap<PathBuf, u64>) -> bool {
        let mut state = self.state();
        let cutoff = retired
            .iter()
            .filter_map(|(path, &n)| (!state.pinned.contains_key(path)).then_some(n))
            .min();
        state.waiting_on = cutoff;
        cutoff.is_some_and(|cutoff| state.clear_of(cutoff))
    }

    pub(crate) fn wake_on_leave(&self, wake: Sender<()>) {
        self.state().wake = Some(wake);
    }
}

impl ReaderGuard {
    pub(crate) fn text(&self) -> Result<TextView, String> {
        opened(self.text.clone())
    }

    pub fn pin(&self, paths: Vec<PathBuf>) -> Arc<FilePin> {
        let mut state = self.readers.state();
        for path in &paths {
            *state.pinned.entry(path.clone()).or_default() += 1;
        }
        Arc::new(FilePin {
            readers: self.readers.clone(),
            paths,
        })
    }

    pub fn retain(&self, pin: Arc<FilePin>) {
        self.retained.lock().unwrap().push(pin);
    }

    pub fn readers(&self) -> &Arc<Readers> {
        &self.readers
    }
}

impl Drop for ReaderGuard {
    fn drop(&mut self) {
        let mut state = self.readers.state();
        state.active.remove(&self.number);
        if state.active.is_empty() {
            self.readers.resumed.notify_all();
        }
        if let Some(cutoff) = state.waiting_on
            && state.clear_of(cutoff)
        {
            state.waiting_on = None;
            if let Some(wake) = &state.wake {
                let _ = wake.send(());
            }
        }
    }
}

impl Drop for Pause {
    fn drop(&mut self) {
        self.readers.state().paused = false;
        self.readers.resumed.notify_all();
    }
}

#[test]
fn checking_a_bad_offset_hashes_a_good_warc_once_per_stamp_outside_the_store() {
    for shared in [false, true] {
        let dir = crate::test_peer::folder().unwrap();
        let segment = crate::Segment::from_key("example.com");
        let mut store = crate::Store::open(dir.path()).unwrap();
        let readers = Readers::new();
        if shared {
            store.track_publications(readers.clone());
        }
        let mut record = crate::CaptureRecord::new("https://example.com/test", 1, "test");
        record.http_status = Some(200);
        store
            .record_response(&segment, record, Some(b"test"), Some(b"test"))
            .unwrap();
        let file = store.seal().unwrap().unwrap();
        let offsets = crate::chunk::index_chunks_in(&dir.path().join("parts").join(segment.dir()))
            .unwrap()
            .pop()
            .unwrap()
            .path;
        let mut bytes = std::fs::read(&offsets).unwrap();
        bytes[8] ^= 1;
        std::fs::write(&offsets, bytes).unwrap();
        HASHES.set(0);
        for attempt in 0..3 {
            if attempt == 2 {
                let copy = dir.path().join("copy");
                std::fs::copy(&file, &copy).unwrap();
                std::fs::rename(&copy, &file).unwrap();
            }
            assert!(store.verify().is_err());
            if shared {
                assert_eq!(HASHES.get(), usize::from(attempt != 0));
                readers.check_replacements(|_| None);
            }
            assert_eq!(HASHES.get(), 1 + usize::from(attempt == 2));
            assert!(store.file_damaged(&offsets));
            assert!(!store.file_damaged(&file));
        }
    }
}
