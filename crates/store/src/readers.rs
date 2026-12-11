use std::collections::BTreeSet;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard};

#[derive(Debug, Default)]
struct State {
    last: u64,
    active: BTreeSet<u64>,
    wake: Option<Sender<()>>,
}

#[derive(Debug, Default)]
pub struct Readers {
    state: Mutex<State>,
}

#[derive(Debug)]
pub struct ReaderGuard {
    readers: Arc<Readers>,
    number: u64,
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
        })
    }

    pub(crate) fn last_entered(&self) -> u64 {
        self.state().last
    }

    pub(crate) fn clear_of(&self, cutoff: u64) -> bool {
        self.state()
            .active
            .first()
            .is_none_or(|&oldest| oldest > cutoff)
    }

    pub(crate) fn wake_on_leave(&self, wake: Sender<()>) {
        self.state().wake = Some(wake);
    }
}

impl Drop for ReaderGuard {
    fn drop(&mut self) {
        let mut state = self.readers.state();
        state.active.remove(&self.number);
        if let Some(wake) = &state.wake {
            let _ = wake.send(());
        }
    }
}
