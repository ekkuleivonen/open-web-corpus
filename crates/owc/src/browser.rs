use std::sync::Arc;
use std::time::{Duration, SystemTime};

use owc_browser::{Browsers, DidNotStart, SandboxUnavailable, pin};
use owc_control::BrowserCheck;

use crate::running_peer::RunningPeer;

const FIRST_WAIT: Duration = Duration::from_secs(5);
const SANDBOX_LONGEST_WAIT: Duration = Duration::from_secs(15);
const LONGEST_WAIT: Duration = Duration::from_secs(60);

fn steady_time() -> Duration {
    use rustix::time::{ClockId, clock_gettime};
    #[cfg(target_os = "linux")]
    let clock = ClockId::Boottime;
    #[cfg(not(target_os = "linux"))]
    let clock = ClockId::Monotonic;
    let time = clock_gettime(clock);
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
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

fn clock_problem(seconds: i64) -> Option<String> {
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
    Some(format!(
        "This computer's clock is {time} {direction}. Set it to the right time."
    ))
}

impl RunningPeer {
    pub(crate) fn read_clock(&self) -> std::sync::MutexGuard<'_, Clock> {
        let mut clock = self.clock.lock().unwrap();
        let wall = SystemTime::UNIX_EPOCH.elapsed().unwrap_or_default();
        let steady = steady_time();
        #[cfg(test)]
        let (wall, steady) = (wall + clock.slept, steady + clock.slept);
        if clock.read(wall, steady) {
            self.browser.send_modify(|check| {
                check.clock_difference =
                    Some(clock.wall.as_secs() as i64 - clock.reports.as_secs() as i64);
                check.clock_problem =
                    Some("This computer's clock has changed. Checking the time again.".into());
            });
            self.browser_recheck.notify_one();
            self.report_changed.notify_one();
            self.compare_board_now.notify_one();
        }
        clock
    }

    pub(crate) fn dispatcher_date(&self) -> anyhow::Result<i64> {
        let clock = self.read_clock();
        let check = self.browser.borrow();
        anyhow::ensure!(check.complete(), check.refusal());
        Ok(clock.wall.as_nanos().try_into()?)
    }

    pub(crate) fn report_now(&self) -> (Duration, bool) {
        let clock = self.read_clock();
        (clock.reports, clock.confirmed.is_some())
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
                check.clock_problem.get_or_insert_with(|| {
                    "This computer's clock has changed. The time could not be checked. This peer will try again within a minute.".into()
                });
                check.clock_difference = previous.clock_difference;
            } else if previous.clock_difference.is_some() {
                check.clock_problem.clone_from(&previous.clock_problem);
                check.clock_difference = previous.clock_difference;
            }
        }
        let complete = check.complete();
        let old = self.browser.send_replace(check);
        drop(clock);
        if confirmed {
            self.expire_reports();
        }
        if confirmed || old.complete() != complete || old.clock_problem.is_some() {
            self.revise_report();
        }
    }
}

pub(crate) async fn keep_checking(browsers: Browsers, running_peer: Arc<RunningPeer>) {
    running_peer
        .browser
        .send_modify(|check| check.allow_no_sandbox = browsers.allows_no_sandbox());
    let recheck = &running_peer.browser_recheck;
    let mut wait = FIRST_WAIT;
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
                    tracing::warn!(problem = format!("{error:#}"), "browser reinstalled");
                    continue;
                }
                Err(failure) => {
                    tracing::error!(error = format!("{failure:#}"), "browser reinstall failed");
                }
            }
        }
        let checked_at = Some(
            SystemTime::UNIX_EPOCH
                .elapsed()
                .unwrap_or_default()
                .as_secs(),
        );
        let mut check = BrowserCheck {
            version: pin().version.into(),
            checked_at,
            ..Default::default()
        };
        let mut cap = LONGEST_WAIT;
        match result {
            Ok(proof) => {
                tracing::info!(page = %proof.page, browser = %proof.browser, "browser checked");
                let difference = proof.clock_difference.unwrap_or_default();
                check.clock_problem = clock_problem(difference);
                if let Some(problem) = &check.clock_problem {
                    tracing::warn!(%problem, "clock check failed");
                } else if proof.clock_difference.is_none() {
                    check.problem = Some("This computer's clock could not be checked.".into());
                }
                check.page = Some(proof.page);
                check.browser = Some(proof.browser);
                check.sandbox_blocked = false;
                check.allow_no_sandbox = browsers.allows_no_sandbox();
                check.clock_difference = proof.clock_difference;
                running_peer.finish_check(generation, check, wait > FIRST_WAIT);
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
                if proof.clock_difference.is_some() {
                    wait = FIRST_WAIT;
                    recheck.notified().await;
                    continue;
                }
            }
            Err(error) => {
                let is_sandbox = error.is::<SandboxUnavailable>();
                let problem = if is_sandbox {
                    format!(
                        "{error}. To let this peer render pages without the browser sandbox, run `owc browser allow-without-sandbox`"
                    )
                } else {
                    format!("{error:#}")
                };
                if is_sandbox {
                    cap = SANDBOX_LONGEST_WAIT;
                }
                let delay = wait.min(cap);
                tracing::warn!(
                    problem = %problem,
                    retry_in_seconds = delay.as_secs(),
                    "browser check failed"
                );
                if problem.contains("ERR_CERT_DATE_INVALID") {
                    check.clock_problem = Some(
                        "This computer's clock is probably wrong. Set it to the right time.".into(),
                    );
                }
                check.problem = Some(problem);
                check.sandbox_blocked = is_sandbox;
                check.allow_no_sandbox = browsers.allows_no_sandbox();
                running_peer.finish_check(generation, check, wait > FIRST_WAIT);
            }
        }
        let delay = wait.min(cap);
        tokio::select! {
            _ = recheck.notified() => wait = FIRST_WAIT,
            _ = tokio::time::sleep(delay) => wait = (delay * 2).min(cap),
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
            assert_eq!(clock_problem(sign * 300), None);
            assert!(clock_problem(sign * 301).unwrap().contains("5 minutes"));
        }
        assert_eq!(
            clock_problem(93601).unwrap(),
            "This computer's clock is 26 hours ahead. Set it to the right time."
        );
        assert_eq!(
            clock_problem(-3599).unwrap(),
            "This computer's clock is 1 hour behind. Set it to the right time."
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
        peer.finish_check(
            0,
            BrowserCheck {
                clock_problem: clock_problem(93600),
                clock_difference: Some(93600),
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
                problem: Some("no check page rendered".into()),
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
