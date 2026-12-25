use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use owc_browser::{Browsers, DidNotStart, SandboxUnavailable, pin};
use owc_control::BrowserCheck;

use crate::replication::Replication;

const FIRST_WAIT: Duration = Duration::from_secs(5);
const SANDBOX_LONGEST_WAIT: Duration = Duration::from_secs(15);
const LONGEST_WAIT: Duration = Duration::from_secs(10 * 60);

pub(crate) struct Clock {
    wall: Duration,
    steady: Instant,
    reports: Duration,
    generation: u64,
}

impl Default for Clock {
    fn default() -> Self {
        let wall = SystemTime::UNIX_EPOCH.elapsed().unwrap_or_default();
        Self {
            wall,
            steady: Instant::now(),
            reports: wall,
            generation: 0,
        }
    }
}

impl Clock {
    fn read(&mut self, wall: Duration, steady: Instant) -> bool {
        let elapsed = steady.duration_since(self.steady);
        let expected = self.reports + elapsed;
        let limit = Duration::from_secs(owc_browser::CLOCK_LIMIT);
        let corrected =
            self.wall.abs_diff(self.reports) > limit && wall.abs_diff(expected) <= limit;
        let jumped = corrected
            || wall.abs_diff(self.wall + elapsed) > Duration::from_secs(5)
            || elapsed > Duration::from_secs(120);
        if jumped {
            self.generation += 1;
        }
        self.reports = if jumped || self.wall != self.reports {
            expected
        } else {
            wall
        };
        self.wall = wall;
        self.steady = steady;
        jumped
    }

    fn checked(&mut self, difference: i64) {
        self.reports = if difference > 0 {
            self.wall
                .saturating_sub(Duration::from_secs(difference as u64))
        } else {
            self.wall + Duration::from_secs(difference.unsigned_abs())
        };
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

impl Replication {
    pub(crate) fn read_clock(&self) -> std::sync::MutexGuard<'_, Clock> {
        let mut clock = self.clock.lock().unwrap();
        if clock.read(
            SystemTime::UNIX_EPOCH.elapsed().unwrap_or_default(),
            Instant::now(),
        ) {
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

    pub(crate) fn report_now(&self) -> Duration {
        self.read_clock().reports
    }

    fn finish_check(&self, generation: u64, check: BrowserCheck) {
        let mut clock = self.read_clock();
        if generation != clock.generation {
            return;
        }
        if check.page.is_some() {
            clock.checked(check.clock_difference.unwrap_or_default());
        }
        let old = self.browser.send_replace(check);
        drop(clock);
        if old.complete() != self.renders_pages() || old.clock_problem.is_some() {
            self.revise_report();
        }
    }
}

pub(crate) async fn keep_checking(browsers: Browsers, replication: Arc<Replication>) {
    replication
        .browser
        .send_modify(|check| check.allow_no_sandbox = browsers.allows_no_sandbox());
    let recheck = &replication.browser_recheck;
    let mut wait = FIRST_WAIT;
    let mut reinstalled = false;
    let mut held = None;
    loop {
        let generation = replication.read_clock().generation;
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
                check.clock_difference = check.clock_problem.as_ref().map(|_| difference);
                replication.finish_check(generation, check);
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
                wait = FIRST_WAIT;
                recheck.notified().await;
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
                let cap = if is_sandbox {
                    SANDBOX_LONGEST_WAIT
                } else {
                    LONGEST_WAIT
                };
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
                replication.finish_check(generation, check);
                tokio::select! {
                    _ = recheck.notified() => {
                        wait = FIRST_WAIT;
                    }
                    _ = tokio::time::sleep(delay) => {
                        wait = (delay * 2).min(cap);
                    }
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

    #[test]
    fn reports_follow_the_steady_clock_during_a_jump_and_recover_after_correction() {
        let start = Instant::now();
        let at = |s: u64| Duration::from_secs(1_800_000_000 + s);
        let mut clock = Clock {
            steady: start,
            wall: at(0),
            reports: at(0),
            generation: 0,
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
        assert!(clock.read(at(605), tick(604)));
        assert_eq!(clock.generation, 3);
        clock.checked(-302);
        assert!(!clock.read(at(607), tick(605)));
        assert!(clock.read(at(609), tick(606)));
        assert_eq!(clock.reports, at(909));
    }
}
