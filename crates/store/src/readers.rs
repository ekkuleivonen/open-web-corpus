use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use crate::search::TextView;

#[derive(Debug, Default)]
pub(crate) struct Damage(Mutex<BTreeMap<PathBuf, (String, Option<crate::Stamp>)>>);

impl Damage {
    pub fn record(&self, site: &str, path: &Path, stamp: crate::Stamp) {
        self.record_file(site, path, Some(stamp));
    }

    pub fn record_file(&self, site: &str, path: &Path, stamp: Option<crate::Stamp>) {
        self.0
            .lock()
            .unwrap()
            .insert(path.into(), (site.into(), stamp));
    }

    pub fn clear(&self, path: &Path) {
        self.0.lock().unwrap().remove(path);
    }

    pub fn contains(&self, path: &Path) -> bool {
        let mut files = self.0.lock().unwrap();
        if let Some((_, saved)) = files.get(path) {
            if !crate::Stamp::read(path).is_ok_and(|now| Some(&now) != saved.as_ref()) {
                return true;
            }
            files.remove(path);
        }
        false
    }

    pub fn files(&self) -> Vec<(String, PathBuf)> {
        let mut files = self.0.lock().unwrap();
        files.retain(|path, (_, saved)| {
            !crate::Stamp::read(path).is_ok_and(|now| Some(&now) != saved.as_ref())
        });
        files
            .iter()
            .map(|(path, (site, _))| (site.clone(), path.clone()))
            .collect()
    }

    pub fn at(&self, site: &str) -> bool {
        let mut files = self.0.lock().unwrap();
        files.retain(|path, (name, saved)| {
            name != site || !crate::Stamp::read(path).is_ok_and(|now| Some(&now) != saved.as_ref())
        });
        files.values().any(|(name, _)| name == site)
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
