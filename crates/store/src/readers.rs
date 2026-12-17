use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

#[derive(Debug, Default)]
struct State {
    last: u64,
    changed: BTreeSet<crate::Part>,
    active: BTreeSet<u64>,
    pinned: BTreeMap<PathBuf, usize>,
    wake: Option<Sender<()>>,
    waiting_on: Option<u64>,
    paused: bool,
    build_error: Option<String>,
    coverage: Option<([u8; 32], bool)>,
}

impl State {
    fn clear_of(&self, cutoff: u64) -> bool {
        self.active.first().is_none_or(|&oldest| oldest > cutoff)
    }
}

#[derive(Debug, Default)]
pub struct Readers {
    state: Mutex<State>,
    resumed: Condvar,
}

#[derive(Debug)]
pub struct ReaderGuard {
    readers: Arc<Readers>,
    number: u64,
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

    pub fn take_changes(&self) -> BTreeSet<crate::Part> {
        std::mem::take(&mut self.state().changed)
    }

    pub(crate) fn changed(&self, part: &crate::Part) {
        self.state().changed.insert(part.clone());
    }

    pub(crate) fn set_build_error(&self, error: Option<String>) {
        self.state().build_error = error;
    }

    pub fn crawl_coverage<E>(
        &self,
        key: [u8; 32],
        check: impl FnOnce() -> Result<bool, E>,
    ) -> Result<bool, E> {
        if let Some((previous, covered)) = self.state().coverage
            && key == previous
        {
            return Ok(covered);
        }
        let covered = check()?;
        self.state().coverage = Some((key, covered));
        Ok(covered)
    }

    pub fn check_rows(&self) -> Result<(), String> {
        match &self.state().build_error {
            Some(error) => Err(format!("could not build parsed rows: {error}")),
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
