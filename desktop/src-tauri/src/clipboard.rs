use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use serde::Serialize;
use tokio::task::AbortHandle;
use zeroize::Zeroizing;

pub const PRIVATE_CLIPBOARD_TTL: Duration = Duration::from_secs(90);
pub const PRIVATE_CLIPBOARD_EVENT: &str = "private-clipboard";

const CLIPBOARD_WRITE_ERROR: &str =
    "Could not copy to the system clipboard. Save a private invitation file instead.";
const CLIPBOARD_CLEAR_ERROR: &str = "Could not clear the system clipboard. Clear it manually.";
const CLIPBOARD_PARTIAL_WRITE_ERROR: &str = "Could not finish copying to the system clipboard and could not verify it was cleared. Clear it manually or choose Clear now.";
const CLIPBOARD_CLOSED_ERROR: &str = "The desktop app is closing.";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipboardStatus {
    pub active: bool,
    pub remaining_ms: u64,
    pub ttl_ms: u64,
    pub clear_error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ClearOutcome {
    Cleared,
    AlreadyChanged,
    Idle,
}

pub trait ClipboardBackend: Send + Sync + 'static {
    fn write_concealed(&self, text: &str) -> Result<(), String>;
    fn clear_if_matching(&self, digests: &[blake3::Hash]) -> Result<bool, String>;
    fn shutdown(&self) {}
}

pub trait Clock: Send + Sync + 'static {
    fn now(&self) -> Duration;
    fn sleep(&self, duration: Duration) -> Pin<Box<dyn Future<Output = ()> + Send>>;
}

pub struct SystemClock(Instant);

impl SystemClock {
    pub fn new() -> Self {
        Self(Instant::now())
    }
}

impl Clock for SystemClock {
    fn now(&self) -> Duration {
        self.0.elapsed()
    }

    fn sleep(&self, duration: Duration) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(tokio::time::sleep(duration))
    }
}

#[derive(Default)]
pub struct SystemClipboard(Mutex<Option<arboard::Clipboard>>);

impl SystemClipboard {
    fn with_clipboard<T>(
        &self,
        error_message: &str,
        action: impl FnOnce(&mut arboard::Clipboard) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut slot = self.0.lock().unwrap();
        let clipboard = match slot.as_mut() {
            Some(clipboard) => clipboard,
            None => {
                let created = arboard::Clipboard::new().map_err(|_| error_message.to_owned())?;
                slot.insert(created)
            }
        };
        action(clipboard)
    }
}

impl ClipboardBackend for SystemClipboard {
    fn write_concealed(&self, text: &str) -> Result<(), String> {
        self.with_clipboard(CLIPBOARD_WRITE_ERROR, |clipboard| {
            let set = clipboard.set();
            #[cfg(target_os = "macos")]
            let set = {
                use arboard::SetExtApple;
                set.exclude_from_history()
            };
            #[cfg(windows)]
            let set = {
                use arboard::SetExtWindows;
                set.exclude_from_history()
                    .exclude_from_cloud()
                    .exclude_from_monitoring()
            };
            #[cfg(all(
                unix,
                not(any(target_os = "macos", target_os = "android", target_os = "emscripten"))
            ))]
            let set = {
                use arboard::SetExtLinux;
                set.exclude_from_history()
            };
            set.text(text).map_err(|_| CLIPBOARD_WRITE_ERROR.to_owned())
        })
    }

    fn clear_if_matching(&self, digests: &[blake3::Hash]) -> Result<bool, String> {
        self.with_clipboard(CLIPBOARD_CLEAR_ERROR, |clipboard| {
            let current = match clipboard.get_text() {
                Ok(text) => Some(Zeroizing::new(text)),
                Err(arboard::Error::ContentNotAvailable) => None,
                Err(_) => return Err(CLIPBOARD_CLEAR_ERROR.to_owned()),
            };
            let matches = current
                .as_deref()
                .is_some_and(|text| digests.contains(&blake3::hash(text.as_bytes())));
            drop(current);
            if matches {
                clipboard
                    .clear()
                    .map_err(|_| CLIPBOARD_CLEAR_ERROR.to_owned())?;
                Ok(true)
            } else {
                Ok(false)
            }
        })
    }

    fn shutdown(&self) {
        self.0.lock().unwrap().take();
    }
}

type ChangeListener = Arc<dyn Fn(ClipboardStatus) + Send + Sync>;

struct ActiveCopy {
    copy_id: u64,
    digests: Vec<blake3::Hash>,
    expires_at: Option<Duration>,
    timer: Option<AbortHandle>,
    clear_error: Option<String>,
}

#[derive(Default)]
struct State {
    closed: bool,
    next_copy_id: u64,
    active: Option<ActiveCopy>,
}

struct Inner {
    backend: Arc<dyn ClipboardBackend>,
    clock: Arc<dyn Clock>,
    ttl: Duration,
    on_change: Mutex<Option<ChangeListener>>,
    state: Mutex<State>,
}

#[derive(Clone)]
pub struct PrivateClipboard(Arc<Inner>);

impl PrivateClipboard {
    pub fn system() -> Self {
        Self::with_parts(
            Arc::new(SystemClipboard::default()),
            Arc::new(SystemClock::new()),
            PRIVATE_CLIPBOARD_TTL,
        )
    }

    pub fn with_parts(
        backend: Arc<dyn ClipboardBackend>,
        clock: Arc<dyn Clock>,
        ttl: Duration,
    ) -> Self {
        Self(Arc::new(Inner {
            backend,
            clock,
            ttl,
            on_change: Mutex::new(None),
            state: Mutex::new(State::default()),
        }))
    }

    pub fn on_change(&self, listener: impl Fn(ClipboardStatus) + Send + Sync + 'static) {
        *self.0.on_change.lock().unwrap() = Some(Arc::new(listener));
    }

    fn notify(&self, status: ClipboardStatus) {
        let listener = self.0.on_change.lock().unwrap().clone();
        if let Some(listener) = listener {
            listener(status);
        }
    }

    fn status_for(&self, state: &State) -> ClipboardStatus {
        let ttl_ms = self.0.ttl.as_millis() as u64;
        match state.active.as_ref() {
            Some(active) => {
                let remaining_ms = active.expires_at.map_or(0, |expires_at| {
                    expires_at.saturating_sub(self.0.clock.now()).as_millis() as u64
                });
                ClipboardStatus {
                    active: true,
                    remaining_ms,
                    ttl_ms,
                    clear_error: active.clear_error.clone(),
                }
            }
            None => ClipboardStatus {
                active: false,
                remaining_ms: 0,
                ttl_ms,
                clear_error: None,
            },
        }
    }

    pub fn copy(&self, secret: Zeroizing<String>) -> Result<ClipboardStatus, String> {
        if secret.is_empty() {
            return Err("Could not read the fleet invitation.".into());
        }
        let digest = blake3::hash(secret.as_bytes());
        let outcome = {
            let mut state = self.0.state.lock().unwrap();
            if state.closed {
                drop(secret);
                return Err(CLIPBOARD_CLOSED_ERROR.into());
            }
            let write_result = self.0.backend.write_concealed(&secret);
            drop(secret);
            if let Err(write_error) = write_result {
                match self.0.backend.clear_if_matching(&[digest]) {
                    Ok(cleared) => {
                        let status = if cleared && let Some(previous) = state.active.take() {
                            if let Some(timer) = previous.timer {
                                timer.abort();
                            }
                            Some(self.status_for(&state))
                        } else {
                            None
                        };
                        Err((write_error, status))
                    }
                    Err(_) => {
                        if let Some(previous) = state.active.as_mut() {
                            if !previous.digests.contains(&digest) {
                                previous.digests.push(digest);
                            }
                            previous.clear_error = Some(CLIPBOARD_PARTIAL_WRITE_ERROR.to_owned());
                        } else {
                            state.next_copy_id += 1;
                            let copy_id = state.next_copy_id;
                            state.active = Some(ActiveCopy {
                                copy_id,
                                digests: vec![digest],
                                expires_at: None,
                                timer: None,
                                clear_error: Some(CLIPBOARD_PARTIAL_WRITE_ERROR.to_owned()),
                            });
                        }
                        let status = self.status_for(&state);
                        Err((CLIPBOARD_PARTIAL_WRITE_ERROR.to_owned(), Some(status)))
                    }
                }
            } else {
                state.next_copy_id += 1;
                let copy_id = state.next_copy_id;
                if let Some(previous) = state.active.take()
                    && let Some(timer) = previous.timer
                {
                    timer.abort();
                }
                let expires_at = self.0.clock.now() + self.0.ttl;
                let manager = self.clone();
                let sleep = self.0.clock.sleep(self.0.ttl);
                let timer = tokio::spawn(async move {
                    sleep.await;
                    let _ = manager.clear_if_matching(Some(copy_id));
                })
                .abort_handle();
                state.active = Some(ActiveCopy {
                    copy_id,
                    digests: vec![digest],
                    expires_at: Some(expires_at),
                    timer: Some(timer),
                    clear_error: None,
                });
                Ok(self.status_for(&state))
            }
        };
        match outcome {
            Ok(status) => {
                self.notify(status.clone());
                Ok(status)
            }
            Err((error, status)) => {
                if let Some(status) = status {
                    self.notify(status);
                }
                Err(error)
            }
        }
    }

    pub fn clear_now(&self) -> Result<ClearOutcome, String> {
        self.clear_if_matching(None)
    }

    pub fn clear_on_exit(&self) {
        let mut state = self.0.state.lock().unwrap();
        state.closed = true;
        if let Some(active) = state.active.take() {
            if let Some(timer) = active.timer {
                timer.abort();
            }
            let _ = self.0.backend.clear_if_matching(&active.digests);
        }
        self.0.backend.shutdown();
    }

    pub fn status(&self) -> ClipboardStatus {
        let state = self.0.state.lock().unwrap();
        self.status_for(&state)
    }

    fn clear_if_matching(&self, expected_copy_id: Option<u64>) -> Result<ClearOutcome, String> {
        let result = {
            let mut state = self.0.state.lock().unwrap();
            if state.closed {
                return Ok(ClearOutcome::Idle);
            }
            let Some(active) = state.active.as_ref() else {
                return Ok(ClearOutcome::Idle);
            };
            if expected_copy_id.is_some_and(|id| id != active.copy_id) {
                return Ok(ClearOutcome::Idle);
            }
            let digests = active.digests.clone();
            match self.0.backend.clear_if_matching(&digests) {
                Ok(cleared) => {
                    if let Some(removed) = state.active.take()
                        && expected_copy_id.is_none()
                        && let Some(timer) = removed.timer
                    {
                        timer.abort();
                    }
                    let outcome = if cleared {
                        ClearOutcome::Cleared
                    } else {
                        ClearOutcome::AlreadyChanged
                    };
                    Ok((outcome, self.status_for(&state)))
                }
                Err(error) => {
                    if let Some(active) = state.active.as_mut() {
                        if expected_copy_id.is_some() {
                            active.expires_at = None;
                            active.timer = None;
                        }
                        active.clear_error = Some(error.clone());
                    }
                    Err((error, self.status_for(&state)))
                }
            }
        };
        match result {
            Ok((outcome, next_status)) => {
                self.notify(next_status);
                Ok(outcome)
            }
            Err((error, next_status)) => {
                self.notify(next_status);
                Err(error)
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use tokio::sync::oneshot;

    #[derive(Default)]
    pub(crate) struct FakeClipboardState {
        pub text: Option<String>,
        pub concealed: bool,
        pub fail_write: bool,
        pub partial_write: bool,
        pub fail_read: bool,
        pub fail_clear: bool,
        pub write_calls: usize,
        pub clear_calls: usize,
        pub shutdown_calls: usize,
    }

    #[derive(Default)]
    pub(crate) struct FakeClipboard(pub Mutex<FakeClipboardState>);

    impl FakeClipboard {
        pub fn overwrite(&self, text: impl Into<String>) {
            let mut state = self.0.lock().unwrap();
            state.text = Some(text.into());
            state.concealed = false;
        }

        pub fn text(&self) -> Option<String> {
            self.0.lock().unwrap().text.clone()
        }

        pub fn concealed(&self) -> bool {
            self.0.lock().unwrap().concealed
        }

        pub fn write_calls(&self) -> usize {
            self.0.lock().unwrap().write_calls
        }

        pub fn clear_calls(&self) -> usize {
            self.0.lock().unwrap().clear_calls
        }

        pub fn shutdown_calls(&self) -> usize {
            self.0.lock().unwrap().shutdown_calls
        }
    }

    impl ClipboardBackend for FakeClipboard {
        fn write_concealed(&self, text: &str) -> Result<(), String> {
            let mut state = self.0.lock().unwrap();
            state.write_calls += 1;
            if state.partial_write {
                state.text = Some(text.to_owned());
                state.concealed = false;
                return Err(CLIPBOARD_WRITE_ERROR.into());
            }
            if state.fail_write {
                return Err(CLIPBOARD_WRITE_ERROR.into());
            }
            state.text = Some(text.to_owned());
            state.concealed = true;
            Ok(())
        }

        fn clear_if_matching(&self, digests: &[blake3::Hash]) -> Result<bool, String> {
            let mut state = self.0.lock().unwrap();
            if state.fail_read {
                return Err(CLIPBOARD_CLEAR_ERROR.into());
            }
            let matches = state
                .text
                .as_deref()
                .is_some_and(|text| digests.contains(&blake3::hash(text.as_bytes())));
            if !matches {
                return Ok(false);
            }
            state.clear_calls += 1;
            if state.fail_clear {
                return Err(CLIPBOARD_CLEAR_ERROR.into());
            }
            state.text = None;
            state.concealed = false;
            Ok(true)
        }

        fn shutdown(&self) {
            self.0.lock().unwrap().shutdown_calls += 1;
        }
    }

    #[derive(Default)]
    struct FakeClockState {
        now: Duration,
        waiters: Vec<(Duration, oneshot::Sender<()>)>,
    }

    #[derive(Default)]
    pub(crate) struct FakeClock(Mutex<FakeClockState>);

    impl FakeClock {
        pub async fn advance(&self, delta: Duration) {
            let ready: Vec<_> = {
                let mut state = self.0.lock().unwrap();
                state.now += delta;
                let now = state.now;
                let mut due = Vec::new();
                let mut pending = Vec::new();
                for (deadline, tx) in state.waiters.drain(..) {
                    if deadline <= now {
                        due.push(tx);
                    } else {
                        pending.push((deadline, tx));
                    }
                }
                state.waiters = pending;
                due
            };
            for tx in ready {
                let _ = tx.send(());
            }
            for _ in 0..8 {
                tokio::task::yield_now().await;
            }
        }

        pub fn pending_timers(&self) -> usize {
            self.0
                .lock()
                .unwrap()
                .waiters
                .iter()
                .filter(|(_, tx)| !tx.is_closed())
                .count()
        }
    }

    impl Clock for FakeClock {
        fn now(&self) -> Duration {
            self.0.lock().unwrap().now
        }

        fn sleep(&self, duration: Duration) -> Pin<Box<dyn Future<Output = ()> + Send>> {
            if duration.is_zero() {
                return Box::pin(std::future::ready(()));
            }
            let (tx, rx) = oneshot::channel();
            {
                let mut state = self.0.lock().unwrap();
                let deadline = state.now + duration;
                state.waiters.push((deadline, tx));
            }
            Box::pin(async move {
                let _ = rx.await;
            })
        }
    }

    #[tokio::test]
    async fn timer_clears_unchanged_invitation_after_ttl_without_real_sleep() {
        let backend = Arc::new(FakeClipboard::default());
        let clock = Arc::new(FakeClock::default());
        let manager =
            PrivateClipboard::with_parts(backend.clone(), clock.clone(), PRIVATE_CLIPBOARD_TTL);
        let events = Arc::new(Mutex::new(Vec::new()));
        let recorded = events.clone();
        manager.on_change(move |status| recorded.lock().unwrap().push(status));

        let status = manager
            .copy(Zeroizing::new("owc3-secret-one".into()))
            .unwrap();
        assert!(status.active);
        assert_eq!(status.remaining_ms, 90_000);
        assert_eq!(status.ttl_ms, 90_000);
        assert_eq!(status.clear_error, None);
        assert!(backend.concealed());
        assert_eq!(backend.text().as_deref(), Some("owc3-secret-one"));

        clock.advance(Duration::from_secs(89)).await;
        assert_eq!(backend.text().as_deref(), Some("owc3-secret-one"));
        let midway = manager.status();
        assert!(midway.active);
        assert_eq!(midway.remaining_ms, 1_000);
        assert_eq!(midway.clear_error, None);

        clock.advance(Duration::from_secs(1)).await;
        assert_eq!(backend.text(), None);
        assert_eq!(backend.clear_calls(), 1);
        assert!(!manager.status().active);
        assert_eq!(manager.status().remaining_ms, 0);
        assert_eq!(manager.status().clear_error, None);
        let events = events.lock().unwrap();
        assert!(events.first().is_some_and(|s| s.active));
        assert!(
            events
                .last()
                .is_some_and(|s| !s.active && s.clear_error.is_none())
        );
    }

    #[tokio::test]
    async fn newer_clipboard_content_is_never_clobbered_by_timer_clear_now_or_exit() {
        let backend = Arc::new(FakeClipboard::default());
        let clock = Arc::new(FakeClock::default());
        let manager =
            PrivateClipboard::with_parts(backend.clone(), clock.clone(), PRIVATE_CLIPBOARD_TTL);

        manager
            .copy(Zeroizing::new("owc3-secret-one".into()))
            .unwrap();
        backend.overwrite("unrelated text");
        clock.advance(PRIVATE_CLIPBOARD_TTL).await;
        assert_eq!(backend.text().as_deref(), Some("unrelated text"));
        assert_eq!(backend.clear_calls(), 0);
        assert!(!manager.status().active);

        manager
            .copy(Zeroizing::new("owc3-secret-two".into()))
            .unwrap();
        backend.overwrite("unrelated text");
        assert_eq!(manager.clear_now().unwrap(), ClearOutcome::AlreadyChanged);
        assert_eq!(backend.text().as_deref(), Some("unrelated text"));
        assert_eq!(backend.clear_calls(), 0);
        assert!(!manager.status().active);

        manager
            .copy(Zeroizing::new("owc3-secret-three".into()))
            .unwrap();
        backend.overwrite("unrelated text");
        manager.clear_on_exit();
        assert_eq!(backend.text().as_deref(), Some("unrelated text"));
        assert_eq!(backend.clear_calls(), 0);
        assert_eq!(backend.shutdown_calls(), 1);
        assert!(!manager.status().active);
    }

    #[tokio::test]
    async fn repeat_copy_resets_timer_and_old_timer_cannot_clear_new_invitation() {
        let backend = Arc::new(FakeClipboard::default());
        let clock = Arc::new(FakeClock::default());
        let manager =
            PrivateClipboard::with_parts(backend.clone(), clock.clone(), PRIVATE_CLIPBOARD_TTL);

        manager.copy(Zeroizing::new("owc3-first".into())).unwrap();
        clock.advance(Duration::from_secs(45)).await;
        let second = manager.copy(Zeroizing::new("owc3-second".into())).unwrap();
        assert_eq!(second.remaining_ms, 90_000);

        clock.advance(Duration::from_secs(45)).await;
        assert_eq!(backend.text().as_deref(), Some("owc3-second"));
        assert_eq!(backend.clear_calls(), 0);
        assert_eq!(manager.status().remaining_ms, 45_000);

        clock.advance(Duration::from_secs(45)).await;
        assert_eq!(backend.text(), None);
        assert_eq!(backend.clear_calls(), 1);
        assert!(!manager.status().active);
    }

    #[tokio::test]
    async fn clear_now_and_clear_on_exit_clear_unchanged_clipboard_immediately() {
        let backend = Arc::new(FakeClipboard::default());
        let clock = Arc::new(FakeClock::default());
        let manager =
            PrivateClipboard::with_parts(backend.clone(), clock.clone(), PRIVATE_CLIPBOARD_TTL);

        manager.copy(Zeroizing::new("owc3-manual".into())).unwrap();
        assert_eq!(manager.clear_now().unwrap(), ClearOutcome::Cleared);
        assert_eq!(backend.text(), None);
        assert_eq!(backend.clear_calls(), 1);
        assert!(!manager.status().active);
        assert_eq!(manager.clear_now().unwrap(), ClearOutcome::Idle);

        manager.copy(Zeroizing::new("owc3-exit".into())).unwrap();
        manager.clear_on_exit();
        assert_eq!(backend.text(), None);
        assert_eq!(backend.clear_calls(), 2);
        assert_eq!(backend.shutdown_calls(), 1);
        assert!(!manager.status().active);
    }

    #[tokio::test]
    async fn backend_write_failure_returns_error_and_starts_no_countdown() {
        let backend = Arc::new(FakeClipboard::default());
        backend.0.lock().unwrap().fail_write = true;
        let clock = Arc::new(FakeClock::default());
        let manager =
            PrivateClipboard::with_parts(backend.clone(), clock.clone(), PRIVATE_CLIPBOARD_TTL);

        let secret = "owc3-do-not-leak-me";
        let error = manager.copy(Zeroizing::new(secret.into())).unwrap_err();
        assert_eq!(error, CLIPBOARD_WRITE_ERROR);
        assert!(!error.contains(secret));
        assert!(!manager.status().active);
        assert_eq!(manager.status().remaining_ms, 0);
        assert_eq!(manager.status().clear_error, None);
        assert_eq!(clock.pending_timers(), 0);
    }

    #[tokio::test]
    async fn ipc_payloads_never_contain_secret() {
        let backend = Arc::new(FakeClipboard::default());
        let clock = Arc::new(FakeClock::default());
        let manager = PrivateClipboard::with_parts(backend, clock, PRIVATE_CLIPBOARD_TTL);

        let secret = "owc3-very-secret-payload";
        let status = manager.copy(Zeroizing::new(secret.into())).unwrap();
        let status_json = serde_json::to_string(&status).unwrap();
        assert!(!status_json.contains("owc3"));
        assert!(!status_json.contains("very-secret-payload"));

        let outcome = manager.clear_now().unwrap();
        let outcome_json = serde_json::to_string(&outcome).unwrap();
        assert!(!outcome_json.contains("owc3"));
        assert!(!outcome_json.contains("very-secret-payload"));
    }

    #[tokio::test]
    async fn failed_timer_read_keeps_tracking_for_manual_clear_and_exit() {
        let backend = Arc::new(FakeClipboard::default());
        let clock = Arc::new(FakeClock::default());
        let manager =
            PrivateClipboard::with_parts(backend.clone(), clock.clone(), PRIVATE_CLIPBOARD_TTL);
        let events = Arc::new(Mutex::new(Vec::new()));
        let recorded = events.clone();
        manager.on_change(move |status| recorded.lock().unwrap().push(status));

        manager
            .copy(Zeroizing::new("owc3-read-fail".into()))
            .unwrap();
        backend.0.lock().unwrap().fail_read = true;
        clock.advance(PRIVATE_CLIPBOARD_TTL).await;

        assert_eq!(backend.text().as_deref(), Some("owc3-read-fail"));
        assert_eq!(backend.clear_calls(), 0);
        let status = manager.status();
        assert!(status.active);
        assert_eq!(status.remaining_ms, 0);
        assert_eq!(status.clear_error.as_deref(), Some(CLIPBOARD_CLEAR_ERROR));
        let last_event = events.lock().unwrap().last().cloned().unwrap();
        assert!(last_event.active);
        assert_eq!(
            last_event.clear_error.as_deref(),
            Some(CLIPBOARD_CLEAR_ERROR)
        );

        backend.0.lock().unwrap().fail_read = false;
        assert_eq!(manager.clear_now().unwrap(), ClearOutcome::Cleared);
        assert_eq!(backend.text(), None);
        assert!(!manager.status().active);
        assert_eq!(manager.status().clear_error, None);

        manager
            .copy(Zeroizing::new("owc3-read-fail-exit".into()))
            .unwrap();
        backend.0.lock().unwrap().fail_read = true;
        clock.advance(PRIVATE_CLIPBOARD_TTL).await;
        assert!(manager.status().active);
        backend.0.lock().unwrap().fail_read = false;
        manager.clear_on_exit();
        assert_eq!(backend.text(), None);
        assert!(!manager.status().active);
    }

    #[tokio::test]
    async fn failed_timer_clear_keeps_tracking_for_manual_clear_and_exit() {
        let backend = Arc::new(FakeClipboard::default());
        let clock = Arc::new(FakeClock::default());
        let manager =
            PrivateClipboard::with_parts(backend.clone(), clock.clone(), PRIVATE_CLIPBOARD_TTL);
        let events = Arc::new(Mutex::new(Vec::new()));
        let recorded = events.clone();
        manager.on_change(move |status| recorded.lock().unwrap().push(status));

        manager
            .copy(Zeroizing::new("owc3-clear-fail".into()))
            .unwrap();
        backend.0.lock().unwrap().fail_clear = true;
        clock.advance(PRIVATE_CLIPBOARD_TTL).await;

        assert_eq!(backend.text().as_deref(), Some("owc3-clear-fail"));
        let status = manager.status();
        assert!(status.active);
        assert_eq!(status.remaining_ms, 0);
        assert_eq!(status.clear_error.as_deref(), Some(CLIPBOARD_CLEAR_ERROR));
        let last_event = events.lock().unwrap().last().cloned().unwrap();
        assert!(last_event.active);
        assert_eq!(
            last_event.clear_error.as_deref(),
            Some(CLIPBOARD_CLEAR_ERROR)
        );

        backend.0.lock().unwrap().fail_clear = false;
        assert_eq!(manager.clear_now().unwrap(), ClearOutcome::Cleared);
        assert_eq!(backend.text(), None);
        assert!(!manager.status().active);
        assert_eq!(manager.status().clear_error, None);

        manager
            .copy(Zeroizing::new("owc3-clear-fail-exit".into()))
            .unwrap();
        backend.0.lock().unwrap().fail_clear = true;
        clock.advance(PRIVATE_CLIPBOARD_TTL).await;
        assert!(manager.status().active);
        backend.0.lock().unwrap().fail_clear = false;
        manager.clear_on_exit();
        assert_eq!(backend.text(), None);
        assert!(!manager.status().active);
    }

    #[tokio::test]
    async fn partial_write_failure_clears_matching_text_or_tracks_for_manual_clear() {
        let backend = Arc::new(FakeClipboard::default());
        let clock = Arc::new(FakeClock::default());
        let manager =
            PrivateClipboard::with_parts(backend.clone(), clock.clone(), PRIVATE_CLIPBOARD_TTL);

        backend.0.lock().unwrap().partial_write = true;
        let error = manager
            .copy(Zeroizing::new("owc3-partial-clean".into()))
            .unwrap_err();
        assert_eq!(error, CLIPBOARD_WRITE_ERROR);
        assert_eq!(backend.text(), None);
        assert!(!manager.status().active);
        assert_eq!(manager.status().clear_error, None);
        assert_eq!(clock.pending_timers(), 0);

        backend.0.lock().unwrap().fail_clear = true;
        let cleanup_error = manager
            .copy(Zeroizing::new("owc3-partial-stuck".into()))
            .unwrap_err();
        assert_eq!(cleanup_error, CLIPBOARD_PARTIAL_WRITE_ERROR);
        assert!(!cleanup_error.contains("owc3-partial-stuck"));
        assert_eq!(backend.text().as_deref(), Some("owc3-partial-stuck"));
        assert!(manager.status().active);
        assert_eq!(manager.status().remaining_ms, 0);
        assert_eq!(
            manager.status().clear_error.as_deref(),
            Some(CLIPBOARD_PARTIAL_WRITE_ERROR)
        );
        assert_eq!(clock.pending_timers(), 0);

        backend.0.lock().unwrap().fail_clear = false;
        assert_eq!(manager.clear_now().unwrap(), ClearOutcome::Cleared);
        assert_eq!(backend.text(), None);
        assert!(!manager.status().active);
        assert_eq!(manager.status().clear_error, None);

        backend.0.lock().unwrap().fail_clear = true;
        let _ = manager
            .copy(Zeroizing::new("owc3-partial-exit".into()))
            .unwrap_err();
        assert!(manager.status().active);
        backend.0.lock().unwrap().fail_clear = false;
        manager.clear_on_exit();
        assert_eq!(backend.text(), None);
        assert!(!manager.status().active);
    }

    #[tokio::test]
    async fn copy_after_clear_on_exit_is_rejected_without_touching_backend_or_starting_timer() {
        let backend = Arc::new(FakeClipboard::default());
        let clock = Arc::new(FakeClock::default());
        let manager =
            PrivateClipboard::with_parts(backend.clone(), clock.clone(), PRIVATE_CLIPBOARD_TTL);

        manager.clear_on_exit();
        assert_eq!(backend.shutdown_calls(), 1);
        let error = manager
            .copy(Zeroizing::new("owc3-after-exit".into()))
            .unwrap_err();
        assert_eq!(error, CLIPBOARD_CLOSED_ERROR);
        assert!(!error.contains("owc3-after-exit"));
        assert_eq!(backend.write_calls(), 0);
        assert_eq!(backend.text(), None);
        assert!(!manager.status().active);
        assert_eq!(clock.pending_timers(), 0);
    }

    #[tokio::test]
    async fn failed_second_copy_with_failed_cleanup_preserves_previous_invitation_tracking() {
        let backend = Arc::new(FakeClipboard::default());
        let clock = Arc::new(FakeClock::default());
        let manager =
            PrivateClipboard::with_parts(backend.clone(), clock.clone(), PRIVATE_CLIPBOARD_TTL);

        manager
            .copy(Zeroizing::new("owc3-first-invitation".into()))
            .unwrap();
        assert_eq!(backend.text().as_deref(), Some("owc3-first-invitation"));

        {
            let mut state = backend.0.lock().unwrap();
            state.fail_write = true;
            state.fail_read = true;
        }
        let error = manager
            .copy(Zeroizing::new("owc3-second-invitation".into()))
            .unwrap_err();
        assert_eq!(error, CLIPBOARD_PARTIAL_WRITE_ERROR);
        assert_eq!(backend.text().as_deref(), Some("owc3-first-invitation"));
        assert!(manager.status().active);
        assert_eq!(
            manager.status().clear_error.as_deref(),
            Some(CLIPBOARD_PARTIAL_WRITE_ERROR)
        );

        {
            let mut state = backend.0.lock().unwrap();
            state.fail_write = false;
            state.fail_read = false;
        }
        assert_eq!(manager.clear_now().unwrap(), ClearOutcome::Cleared);
        assert_eq!(backend.text(), None);
        assert!(!manager.status().active);
        assert_eq!(manager.status().clear_error, None);

        manager
            .copy(Zeroizing::new("owc3-first-for-exit".into()))
            .unwrap();
        {
            let mut state = backend.0.lock().unwrap();
            state.fail_write = true;
            state.fail_read = true;
        }
        let _ = manager
            .copy(Zeroizing::new("owc3-second-for-exit".into()))
            .unwrap_err();
        {
            let mut state = backend.0.lock().unwrap();
            state.fail_write = false;
            state.fail_read = false;
        }
        manager.clear_on_exit();
        assert_eq!(backend.text(), None);
        assert!(!manager.status().active);
    }
}
