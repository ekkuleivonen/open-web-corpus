use std::sync::Arc;
use std::time::{Duration, SystemTime};

use owc_browser::{Browsers, CheckPageFailed, DidNotStart, SandboxUnavailable, pin};
use owc_control::{BrowserCheck, LockReason, PeerLock};

use crate::running_peer::RunningPeer;

const FIRST_WAIT: Duration = Duration::from_secs(5);
const SANDBOX_LONGEST_WAIT: Duration = Duration::from_secs(15);
const LONGEST_WAIT: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug)]
pub struct OnlineCheck {
    pub probe_interval: Duration,
    pub retry_interval: Duration,
    pub lock_after: Duration,
    pub probe_timeout: Duration,
    pub clock_retry_interval: Duration,
}

impl Default for OnlineCheck {
    fn default() -> Self {
        Self {
            probe_interval: Duration::from_secs(20),
            retry_interval: Duration::from_secs(5),
            lock_after: Duration::from_secs(60),
            probe_timeout: Duration::from_secs(5),
            clock_retry_interval: FIRST_WAIT,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OnlineOutcome {
    Unchanged,
    Locked,
    Unlocked,
}

pub(crate) struct OnlineTracker {
    lock_after: Duration,
    sleep_gap: Duration,
    offline_since: Option<Duration>,
    last_probe: Option<Duration>,
    locked: bool,
}

impl OnlineTracker {
    pub(crate) fn new(lock_after: Duration, sleep_gap: Duration) -> Self {
        Self {
            lock_after,
            sleep_gap,
            offline_since: None,
            last_probe: None,
            locked: false,
        }
    }

    pub(crate) fn is_degraded(&self) -> bool {
        self.offline_since.is_some() || self.locked
    }

    pub(crate) fn record(&mut self, now: Duration, online: bool) -> OnlineOutcome {
        if online {
            self.offline_since = None;
            self.last_probe = Some(now);
            if self.locked {
                self.locked = false;
                return OnlineOutcome::Unlocked;
            }
            return OnlineOutcome::Unchanged;
        }
        if !self.locked
            && let Some(last) = self.last_probe
            && now.saturating_sub(last) > self.sleep_gap
        {
            self.offline_since = Some(now);
        }
        self.last_probe = Some(now);
        let since = *self.offline_since.get_or_insert(now);
        if !self.locked && now.saturating_sub(since) >= self.lock_after {
            self.locked = true;
            return OnlineOutcome::Locked;
        }
        OnlineOutcome::Unchanged
    }
}

#[cfg(unix)]
fn steady_time() -> Duration {
    use rustix::time::{ClockId, clock_gettime};
    #[cfg(target_os = "linux")]
    let clock = ClockId::Boottime;
    #[cfg(not(target_os = "linux"))]
    let clock = ClockId::Monotonic;
    let time = clock_gettime(clock);
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

#[cfg(not(unix))]
fn steady_time() -> Duration {
    use std::sync::OnceLock;
    use std::time::Instant;
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    EPOCH.get_or_init(Instant::now).elapsed()
}

fn now_unix_secs() -> u64 {
    SystemTime::UNIX_EPOCH
        .elapsed()
        .unwrap_or_default()
        .as_secs()
}

pub(crate) struct Clock {
    wall: Duration,
    steady: Duration,
    confirmed: Option<(Duration, Duration)>,
    difference: i64,
    rechecking: bool,
    reports: Duration,
    generation: u64,
    #[cfg(test)]
    pub(crate) slept: Duration,
}

impl Default for Clock {
    fn default() -> Self {
        Self::at(
            SystemTime::UNIX_EPOCH.elapsed().unwrap_or_default(),
            steady_time(),
        )
    }
}

impl Clock {
    pub(crate) fn at(wall: Duration, steady: Duration) -> Self {
        Self {
            wall,
            steady,
            confirmed: None,
            difference: 0,
            rechecking: false,
            reports: wall,
            generation: 0,
            #[cfg(test)]
            slept: Duration::ZERO,
        }
    }

    pub(crate) fn times(&self) -> (Duration, Duration) {
        (self.steady, self.wall)
    }

    pub(crate) fn true_time(&self) -> Option<Duration> {
        let (wall, steady) = self.confirmed?;
        let now = wall + self.steady.saturating_sub(steady);
        Some(without(now, self.difference))
    }

    pub(crate) fn read(&mut self, wall: Duration, steady: Duration) -> bool {
        let elapsed = steady.saturating_sub(self.steady);
        let expected = self.reports + elapsed;
        let limit = Duration::from_secs(owc_browser::CLOCK_LIMIT);
        let corrected =
            self.wall.abs_diff(self.reports) > limit && wall.abs_diff(expected) <= limit;
        let drifted = !self.rechecking
            && self.confirmed.is_some_and(|(then, start)| {
                wall.abs_diff(then + steady.saturating_sub(start)) > Duration::from_secs(60)
            });
        let jumped =
            corrected || drifted || wall.abs_diff(self.wall + elapsed) > Duration::from_secs(5);
        if jumped {
            self.generation += 1;
            self.rechecking = true;
        }
        self.reports = if self.rechecking || self.wall != self.reports {
            expected
        } else {
            wall
        };
        self.wall = wall;
        self.steady = steady;
        jumped
    }

    pub(crate) fn checked(&mut self, difference: i64) {
        self.confirmed = Some((self.wall, self.steady));
        self.difference = difference;
        self.rechecking = false;
        self.reports = if difference.unsigned_abs() <= owc_browser::CLOCK_LIMIT {
            self.wall
        } else {
            without(self.wall, difference)
        };
    }
}

fn without(time: Duration, difference: i64) -> Duration {
    let seconds = Duration::from_secs(difference.unsigned_abs());
    if difference > 0 {
        time.saturating_sub(seconds)
    } else {
        time + seconds
    }
}

fn clock_detail(seconds: i64) -> Option<String> {
    let amount = seconds.unsigned_abs();
    if amount <= owc_browser::CLOCK_LIMIT {
        return None;
    }
    let direction = if seconds > 0 { "ahead" } else { "behind" };
    let minutes = (amount + 30) / 60;
    let time = if minutes < 60 {
        format!("{minutes} minutes")
    } else if minutes < 120 && minutes != 60 {
        format!(
            "1 hour and {} minute{}",
            minutes - 60,
            if minutes == 61 { "" } else { "s" }
        )
    } else if minutes == 60 {
        "1 hour".into()
    } else {
        format!("{} hours", (minutes + 30) / 60)
    };
    Some(format!("This computer's clock is {time} {direction}."))
}

fn clock_lock(seconds: i64) -> Option<PeerLock> {
    clock_detail(seconds).map(|detail| PeerLock::wrong_clock(Some(detail)))
}

impl RunningPeer {
    pub(crate) fn read_clock(&self) -> std::sync::MutexGuard<'_, Clock> {
        let mut clock = self.clock.lock().unwrap();
        let wall = SystemTime::UNIX_EPOCH.elapsed().unwrap_or_default();
        let steady = steady_time();
        #[cfg(test)]
        let (wall, steady) = (wall + clock.slept, steady + clock.slept);
        if clock.read(wall, steady) {
            let lock = PeerLock::wrong_clock(Some(
                "This computer's clock has changed. Checking the time again.".into(),
            ));
            self.browser.send_modify(|check| {
                check.clock_difference =
                    Some(clock.wall.as_secs() as i64 - clock.reports.as_secs() as i64);
                check.clock_problem = Some(lock.refusal());
                check.lock = Some(lock);
            });
            self.browser_recheck.notify_one();
            self.report_changed.notify_one();
            self.compare_board_now.notify_one();
        }
        clock
    }

    pub(crate) fn dispatcher_date(&self) -> anyhow::Result<i64> {
        let wall = self.read_clock().wall;
        if self.fleets.removed(self.fleets.own.peer) {
            anyhow::bail!(PeerLock::removed_from_network().refusal());
        }
        let check = self.browser.borrow();
        anyhow::ensure!(check.complete(), check.refusal());
        Ok(wall.as_nanos().try_into()?)
    }

    pub(crate) fn report_now(&self) -> (Duration, bool) {
        let clock = self.read_clock();
        (clock.reports, clock.confirmed.is_some())
    }

    pub(crate) fn set_offline_lock(&self, locked: bool) {
        let clock = self.read_clock();
        if clock.rechecking {
            return;
        }
        let mut changed = false;
        self.browser.send_modify(|check| {
            let was_complete = check.complete();
            let was_reason = check.effective_lock().map(|lock| lock.reason);
            if locked {
                check.lock = Some(PeerLock::no_internet());
                check.checked_at = Some(now_unix_secs());
            } else if check
                .lock
                .as_ref()
                .is_some_and(|lock| lock.reason == LockReason::NoInternet)
            {
                check.lock = None;
                check.checked_at = Some(now_unix_secs());
            }
            changed = was_complete != check.complete()
                || was_reason != check.effective_lock().map(|lock| lock.reason);
        });
        drop(clock);
        if changed {
            self.revise_report();
        }
    }

    pub(crate) fn confirm_clock(&self, generation: u64, difference: i64) -> bool {
        let mut clock = self.read_clock();
        if generation != clock.generation {
            return false;
        }
        clock.checked(difference);
        let lock = clock_lock(difference);
        let mut complete = false;
        self.browser.send_modify(|check| {
            check.checked_at = Some(now_unix_secs());
            check.problem = None;
            if let Some(lock) = lock {
                let refusal = lock.refusal();
                tracing::warn!(problem = %refusal, "clock check failed");
                check.clock_problem = Some(refusal);
                check.clock_difference = Some(difference);
                check.lock = Some(lock);
            } else {
                check.clock_problem = None;
                check.clock_difference = None;
                if check.lock.as_ref().is_some_and(|existing| {
                    matches!(
                        existing.reason,
                        LockReason::NoInternet | LockReason::WrongClock
                    )
                }) {
                    check.lock = None;
                }
            }
            complete = check.complete();
        });
        drop(clock);
        self.expire_reports();
        self.revise_report();
        complete
    }

    fn finish_check(&self, generation: u64, mut check: BrowserCheck, retry: bool) {
        let mut clock = self.read_clock();
        if generation != clock.generation {
            return;
        }
        let confirmed = check.clock_difference.is_some();
        if let Some(difference) = check.clock_difference {
            if check.clock_problem.is_none() {
                check.clock_difference = None;
            }
            clock.checked(difference);
        } else {
            let previous = self.browser.borrow();
            if retry && previous.complete() && check.page.is_none() && !check.sandbox_blocked {
                return;
            }
            if clock.rechecking {
                let lock = PeerLock::wrong_clock(Some(
                    "This computer's clock has changed. The time could not be checked; trying again within a minute.".into(),
                ));
                check.clock_problem.get_or_insert_with(|| lock.refusal());
                check.lock = Some(lock);
                check.clock_difference = previous.clock_difference;
            } else if previous.clock_difference.is_some() {
                check.clock_problem.clone_from(&previous.clock_problem);
                check.clock_difference = previous.clock_difference;
                if check.lock.is_none() {
                    check.lock.clone_from(&previous.lock);
                }
            }
        }
        let complete = check.complete();
        let lock_reason = check.effective_lock().map(|lock| lock.reason);
        let old = self.browser.send_replace(check);
        drop(clock);
        if confirmed {
            self.expire_reports();
        }
        if confirmed
            || old.complete() != complete
            || old.effective_lock().map(|lock| lock.reason) != lock_reason
            || old.clock_problem.is_some()
        {
            self.revise_report();
        }
    }
}

pub(crate) async fn keep_checking(
    browsers: Browsers,
    running_peer: Arc<RunningPeer>,
    online: OnlineCheck,
) {
    running_peer
        .browser
        .send_modify(|check| check.allow_no_sandbox = browsers.allows_no_sandbox());
    let recheck = &running_peer.browser_recheck;
    let mut wait = FIRST_WAIT;
    let sleep_gap = (online.probe_interval * 3).max(Duration::from_secs(30));
    let mut tracker = OnlineTracker::new(online.lock_after, sleep_gap);
    let mut reinstalled = false;
    let mut held = None;
    loop {
        let generation = running_peer.read_clock().generation;
        let result = async {
            if held.is_none() {
                held = Some(browsers.hold().await?);
            }
            browsers.install().await?;
            browsers.check().await
        }
        .await;
        if let Err(error) = &result
            && error.is::<DidNotStart>()
            && !error.is::<SandboxUnavailable>()
            && !reinstalled
            && damaged(&browsers).await
        {
            match browsers.reinstall().await {
                Ok(_) => {
                    reinstalled = true;
                    tracing::warn!(detail = format!("{error:#}"), "browser reinstalled");
                    continue;
                }
                Err(failure) => {
                    tracing::error!(error = format!("{failure:#}"), "browser reinstall failed");
                }
            }
        }
        let checked_at = Some(now_unix_secs());
        let mut check = BrowserCheck {
            version: pin().version.into(),
            checked_at,
            ..Default::default()
        };
        let mut cap = LONGEST_WAIT;
        let mut no_internet_startup = false;
        let is_retry = wait > FIRST_WAIT;
        match result {
            Ok(proof) => {
                tracing::info!(page = %proof.page, browser = %proof.browser, "browser checked");
                let difference = proof.clock_difference.unwrap_or_default();
                let lock = clock_lock(difference);
                if let Some(lock) = lock {
                    let problem = lock.refusal();
                    tracing::warn!(%problem, "clock check failed");
                    check.clock_problem = Some(problem);
                    check.lock = Some(lock);
                } else if proof.clock_difference.is_none() {
                    check.problem = Some("This computer's clock could not be checked.".into());
                }
                check.page = Some(proof.page);
                check.browser = Some(proof.browser);
                check.sandbox_blocked = false;
                check.allow_no_sandbox = browsers.allows_no_sandbox();
                check.clock_difference = proof.clock_difference;
                running_peer.finish_check(generation, check, is_retry);
                match browsers.remove_unused().await {
                    Ok(removed) => {
                        for version in removed {
                            tracing::info!(%version, "browser removed");
                        }
                    }
                    Err(error) => {
                        tracing::warn!(error = format!("{error:#}"), "browser cleanup failed");
                    }
                }
                if running_peer.browser.borrow().complete() {
                    wait = FIRST_WAIT;
                    tracker.record(steady_time(), true);
                    monitor_online(&browsers, &running_peer, online, &mut tracker, generation)
                        .await;
                    continue;
                }
            }
            Err(error) => {
                let is_sandbox = error.is::<SandboxUnavailable>();
                let lock = if is_sandbox {
                    cap = SANDBOX_LONGEST_WAIT;
                    PeerLock::sandbox_blocked()
                } else if let Some(failed) = error.downcast_ref::<CheckPageFailed>() {
                    if failed.cert_date_invalid {
                        PeerLock::wrong_clock(None)
                    } else {
                        no_internet_startup = true;
                        PeerLock::no_internet()
                    }
                } else {
                    PeerLock::browser_broken()
                };
                let delay = wait.min(cap);
                tracing::warn!(
                    problem = %lock.refusal(),
                    detail = format!("{error:#}"),
                    reason = ?lock.reason,
                    retry_in_seconds = delay.as_secs(),
                    "browser check failed"
                );
                if lock.reason == LockReason::WrongClock {
                    check.clock_problem = Some(lock.refusal());
                }
                check.lock = Some(lock);
                check.sandbox_blocked = is_sandbox;
                check.allow_no_sandbox = browsers.allows_no_sandbox();
                running_peer.finish_check(generation, check, is_retry);
            }
        }
        if no_internet_startup {
            loop {
                tokio::select! {
                    _ = recheck.notified() => {
                        wait = FIRST_WAIT;
                        break;
                    }
                    _ = tokio::time::sleep(online.retry_interval) => {}
                }
                match browsers.probe_online(online.probe_timeout, false).await {
                    Ok(_) => {
                        wait = FIRST_WAIT;
                        break;
                    }
                    Err(error) => {
                        tracing::warn!(detail = format!("{error:#}"), "internet check failed");
                    }
                }
            }
            continue;
        }
        let delay = wait.min(cap);
        tokio::select! {
            _ = recheck.notified() => wait = FIRST_WAIT,
            _ = tokio::time::sleep(delay) => wait = (delay * 2).min(cap),
        }
    }
}

fn next_probe_wait(
    online: OnlineCheck,
    degraded: bool,
    needs_clock: bool,
    clock_wait: Duration,
) -> Duration {
    if degraded {
        online.retry_interval
    } else if needs_clock {
        clock_wait.min(online.probe_interval)
    } else {
        online.probe_interval
    }
}

async fn monitor_online(
    browsers: &Browsers,
    running_peer: &RunningPeer,
    online: OnlineCheck,
    tracker: &mut OnlineTracker,
    generation: u64,
) {
    let recheck = &running_peer.browser_recheck;
    let mut clock_wait = online.clock_retry_interval;
    loop {
        let needs_clock = running_peer.read_clock().true_time().is_none();
        let interval = next_probe_wait(online, tracker.is_degraded(), needs_clock, clock_wait);
        tokio::select! {
            _ = recheck.notified() => return,
            _ = tokio::time::sleep(interval) => {}
        }
        match browsers
            .probe_online(online.probe_timeout, needs_clock)
            .await
        {
            Ok(clock_difference) => {
                match tracker.record(steady_time(), true) {
                    OnlineOutcome::Unlocked => {
                        if running_peer.read_clock().rechecking {
                            return;
                        }
                        tracing::info!("internet connection restored; unlocking peer");
                        running_peer.set_offline_lock(false);
                    }
                    OnlineOutcome::Locked | OnlineOutcome::Unchanged => {}
                }
                if needs_clock {
                    if let Some(seconds) = clock_difference {
                        clock_wait = online.clock_retry_interval;
                        if !running_peer.confirm_clock(generation, seconds) {
                            return;
                        }
                    } else {
                        clock_wait = (clock_wait * 2).min(online.probe_interval);
                    }
                }
            }
            Err(error) => {
                tracing::warn!(detail = format!("{error:#}"), "internet check failed");
                if tracker.record(steady_time(), false) == OnlineOutcome::Locked {
                    tracing::warn!("internet connection lost; locking peer");
                    running_peer.set_offline_lock(true);
                }
            }
        }
    }
}

async fn damaged(browsers: &Browsers) -> bool {
    let browsers = browsers.clone();
    tokio::task::spawn_blocking(move || !browsers.intact())
        .await
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn five_minutes_is_allowed_in_either_direction() {
        for sign in [-1, 1] {
            assert_eq!(clock_lock(sign * 300), None);
            let lock = clock_lock(sign * 301).unwrap();
            assert_eq!(lock.reason, LockReason::WrongClock);
            assert!(lock.detail.as_deref().unwrap().contains("5 minutes"));
            assert!(lock.advice.contains("time zone"));
        }
        assert_eq!(
            clock_lock(93601).unwrap().refusal(),
            "Wrong clock. This computer's clock is 26 hours ahead. Set the right time or time zone."
        );
        assert_eq!(
            clock_lock(-3599).unwrap().refusal(),
            "Wrong clock. This computer's clock is 1 hour behind. Set the right time or time zone."
        );
    }

    #[test]
    fn short_internet_drop_does_not_lock_while_two_minute_drop_locks_and_unlocks() {
        let mut tracker = OnlineTracker::new(Duration::from_secs(60), Duration::from_secs(60));
        let sec = Duration::from_secs;

        assert_eq!(tracker.record(sec(0), true), OnlineOutcome::Unchanged);
        assert!(!tracker.is_degraded());

        assert_eq!(tracker.record(sec(10), false), OnlineOutcome::Unchanged);
        assert!(tracker.is_degraded());
        assert_eq!(tracker.record(sec(20), false), OnlineOutcome::Unchanged);
        assert_eq!(tracker.record(sec(30), true), OnlineOutcome::Unchanged);
        assert!(!tracker.is_degraded());

        assert_eq!(tracker.record(sec(50), false), OnlineOutcome::Unchanged);
        assert_eq!(tracker.record(sec(109), false), OnlineOutcome::Unchanged);
        assert_eq!(tracker.record(sec(110), false), OnlineOutcome::Locked);
        assert_eq!(tracker.record(sec(170), false), OnlineOutcome::Unchanged);
        assert_eq!(tracker.record(sec(175), true), OnlineOutcome::Unlocked);
        assert!(!tracker.is_degraded());
    }

    #[test]
    fn waking_from_sleep_resets_offline_grace_period() {
        let mut tracker = OnlineTracker::new(Duration::from_secs(60), Duration::from_secs(60));
        let sec = Duration::from_secs;

        assert_eq!(tracker.record(sec(10), false), OnlineOutcome::Unchanged);
        assert_eq!(tracker.record(sec(3610), false), OnlineOutcome::Unchanged);
        assert_eq!(tracker.record(sec(3669), false), OnlineOutcome::Unchanged);
        assert_eq!(tracker.record(sec(3670), false), OnlineOutcome::Locked);
    }

    #[tokio::test]
    async fn unconfirmed_clock_still_locks_within_two_minutes_on_outage_and_confirms_after() {
        let dir = tempfile::tempdir().unwrap();
        let peer = crate::discovery::Discovery::with_builder(
            dir.path(),
            crate::network::Network::new(None).unwrap(),
            iroh::Endpoint::builder(iroh::endpoint::presets::Minimal),
        )
        .await
        .unwrap();
        let running = &peer.running_peer;
        running.finish_check(
            0,
            BrowserCheck {
                page: Some("http://localhost/".into()),
                problem: Some("This computer's clock could not be checked.".into()),
                checked_at: Some(1),
                ..Default::default()
            },
            false,
        );
        assert!(running.renders_pages());
        assert!(running.read_clock().true_time().is_none());

        let online = OnlineCheck::default();
        let sleep_gap = (online.probe_interval * 3).max(Duration::from_secs(30));
        let mut tracker = OnlineTracker::new(online.lock_after, sleep_gap);
        let mut now = Duration::ZERO;
        let mut clock_wait = online.clock_retry_interval;
        let worst_case_probe = online.probe_timeout * 2;
        let mut locked_at = None;
        for _ in 0..20 {
            let needs_clock = running.read_clock().true_time().is_none();
            let wait = next_probe_wait(online, tracker.is_degraded(), needs_clock, clock_wait);
            now += wait + worst_case_probe;
            if tracker.record(now, false) == OnlineOutcome::Locked {
                running.set_offline_lock(true);
                locked_at = Some(now);
                break;
            }
            clock_wait = (clock_wait * 2).min(online.probe_interval);
        }
        let locked_at = locked_at.expect("outage should lock even with unconfirmed clock");
        assert!(
            locked_at >= Duration::from_secs(60) && locked_at <= Duration::from_secs(90),
            "expected lock near 60s and well under 120s, got {locked_at:?}"
        );
        assert_eq!(running.peer_lock(), Some(PeerLock::no_internet()));
        assert!(!running.renders_pages());

        now += online.retry_interval;
        assert_eq!(tracker.record(now, true), OnlineOutcome::Unlocked);
        running.set_offline_lock(false);
        assert!(running.confirm_clock(0, 0));
        assert!(running.renders_pages());
        assert_eq!(running.peer_lock(), None);
        assert!(running.read_clock().true_time().is_some());
        assert_eq!(running.browser_check().problem, None);
    }

    #[tokio::test]
    async fn removed_peer_locks_with_removed_from_network() {
        let dir = tempfile::tempdir().unwrap();
        let peer = crate::discovery::Discovery::with_builder(
            dir.path(),
            crate::network::Network::new(None).unwrap(),
            iroh::Endpoint::builder(iroh::endpoint::presets::Minimal),
        )
        .await
        .unwrap();
        let running = &peer.running_peer;
        running.finish_check(
            0,
            BrowserCheck {
                page: Some("http://localhost/".into()),
                checked_at: Some(1),
                clock_difference: Some(0),
                ..Default::default()
            },
            false,
        );
        assert!(running.renders_pages());
        assert_eq!(running.peer_lock(), None);

        running.fleets.remove(running.fleets.own.peer).unwrap();
        assert!(!running.renders_pages());
        assert_eq!(running.peer_lock(), Some(PeerLock::removed_from_network()));
        assert_eq!(
            running.lock_refusal(),
            "Removed from the network. Join again or start afresh. Run `owc join` or `owc network create --solo`."
        );
    }

    #[tokio::test]
    async fn a_missing_date_cannot_clear_a_confirmed_clock_fault() {
        let dir = tempfile::tempdir().unwrap();
        let peer = crate::discovery::Discovery::with_builder(
            dir.path(),
            crate::network::Network::new(None).unwrap(),
            iroh::Endpoint::builder(iroh::endpoint::presets::Minimal),
        )
        .await
        .unwrap();
        let peer = &peer.running_peer;
        let rendered = BrowserCheck {
            page: Some("http://localhost/".into()),
            checked_at: Some(1),
            ..Default::default()
        };
        let lock = clock_lock(93600).unwrap();
        peer.finish_check(
            0,
            BrowserCheck {
                clock_problem: Some(lock.refusal()),
                clock_difference: Some(93600),
                lock: Some(lock),
                ..rendered.clone()
            },
            false,
        );
        let before = peer.report_now().0;
        peer.finish_check(0, rendered.clone(), true);
        assert!(!peer.renders_pages());
        assert!(peer.report_now().0.abs_diff(before) < Duration::from_secs(5));
        peer.clock.lock().unwrap().wall += Duration::from_secs(93600);
        let generation = peer.read_clock().generation;
        peer.finish_check(generation, rendered.clone(), false);
        assert!(peer.browser_check().refusal().contains("within a minute"));
        assert!(!peer.renders_pages());
        let right = BrowserCheck {
            clock_difference: Some(0),
            ..rendered
        };
        peer.finish_check(0, right.clone(), false);
        assert!(!peer.renders_pages());
        peer.finish_check(generation, right, true);
        assert!(peer.renders_pages());
        peer.finish_check(
            generation,
            BrowserCheck {
                lock: Some(PeerLock::no_internet()),
                ..Default::default()
            },
            true,
        );
        assert!(peer.renders_pages());
    }

    #[tokio::test]
    async fn a_clock_a_few_minutes_out_is_allowed_but_its_difference_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let peer = crate::discovery::Discovery::with_builder(
            dir.path(),
            crate::network::Network::new(None).unwrap(),
            iroh::Endpoint::builder(iroh::endpoint::presets::Minimal),
        )
        .await
        .unwrap();
        let check = BrowserCheck {
            page: Some("http://localhost/".into()),
            clock_difference: Some(-240),
            ..Default::default()
        };
        peer.running_peer.finish_check(0, check, false);
        assert!(peer.running_peer.renders_pages());
        let clock = peer.running_peer.read_clock();
        assert_eq!(clock.reports, clock.wall);
        let ahead = clock.true_time().unwrap().as_secs() - clock.wall.as_secs();
        assert!((239..=241).contains(&ahead), "{ahead}");
    }

    #[test]
    fn gradual_drift_is_measured_from_the_last_check() {
        let mut clock = Clock::default();
        clock.checked(0);
        let (wall, steady) = (clock.wall, clock.steady);
        let mut step = |n| {
            clock.read(
                wall + Duration::from_secs(2 * n),
                steady + Duration::from_secs(n),
            )
        };
        for n in 1..=60 {
            assert!(!step(n));
        }
        assert!(step(61));
        assert!(!step(62));
    }

    #[test]
    fn reports_follow_the_steady_clock_during_a_jump_and_recover_after_correction() {
        let start = steady_time();
        let at = |s: u64| Duration::from_secs(1_800_000_000 + s);
        let mut clock = Clock {
            steady: start,
            wall: at(0),
            reports: at(0),
            ..Clock::default()
        };
        let tick = |s| start + Duration::from_secs(s);
        assert!(!clock.read(at(2), tick(1)));
        assert!(clock.read(at(93603), tick(2)));
        assert_eq!(clock.reports, at(3));
        clock.checked(93600);
        assert!(!clock.read(at(93604), tick(3)));
        assert_eq!(clock.reports, at(4));
        assert!(clock.read(at(5), tick(4)));
        clock.checked(0);
        assert_eq!(clock.reports, at(5));
        assert!(!clock.read(at(605), tick(604)));
        assert_eq!(clock.generation, 2);
        clock.checked(-302);
        assert!(!clock.read(at(607), tick(605)));
        assert!(clock.read(at(609), tick(606)));
        assert_eq!(clock.reports, at(909));
    }
}
