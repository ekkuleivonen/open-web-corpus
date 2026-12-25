use super::*;
use std::{cmp::Reverse, collections::BinaryHeap, num::NonZeroU32};
use tokio::sync::Notify;

pub struct FrontierPace {
    pace: Pace,
    limit: usize,
    turn: SiteLock<()>,
    changed: Notify,
    state: Mutex<State>,
}

struct State {
    site: Site,
    active: std::collections::BTreeMap<u64, Option<Instant>>,
    serial: u64,
    releases: BinaryHeap<Reverse<Instant>>,
}

pub struct Place<'a> {
    frontier: &'a FrontierPace,
    id: u64,
    prev_next: Option<Instant>,
    set_next: Instant,
    unused: bool,
}

fn wall_micros() -> i64 {
    SystemTime::UNIX_EPOCH
        .elapsed()
        .unwrap_or_default()
        .as_micros() as i64
}

impl FrontierPace {
    pub fn new(limit: NonZeroU32) -> Self {
        let interval = Duration::from_nanos(1_000_000_000u64.div_ceil(limit.get().into()));
        Self {
            pace: Pace {
                interval,
                ..Default::default()
            },
            limit: limit.get() as usize,
            turn: Default::default(),
            changed: Notify::new(),
            state: Mutex::new(State {
                site: Site {
                    interval,
                    next: None,
                    recent: VecDeque::new(),
                },
                active: Default::default(),
                serial: 0,
                releases: BinaryHeap::new(),
            }),
        }
    }

    pub fn snapshot(&self) -> (i64, u64, Vec<Duration>, Vec<i64>) {
        let state = self.state.lock().unwrap();
        let now = Instant::now();
        let wall = wall_micros();
        let stamp =
            |t: Instant| wall.saturating_add(t.saturating_duration_since(now).as_micros() as i64);
        let releases = state
            .releases
            .iter()
            .map(|t| stamp(t.0))
            .chain(
                state
                    .active
                    .values()
                    .map(|until| stamp(until.unwrap_or(now).max(now) + Duration::from_secs(1))),
            )
            .collect();
        (
            state.site.next.map_or(0, stamp),
            state.site.interval.as_nanos().div_ceil(1000) as u64,
            state.site.recent.iter().copied().collect(),
            releases,
        )
    }

    pub fn restore(
        &self,
        checkpoint: i64,
        next: i64,
        interval: u64,
        recent: &[Duration],
        releases: &[i64],
    ) {
        let mut state = self.state.lock().unwrap();
        let wall = wall_micros().max(checkpoint / 1000);
        let now = Instant::now();
        let instant = |t: i64| {
            now + Duration::from_micros(t.saturating_sub(wall).clamp(0, 900_000_000) as u64)
        };
        if next > wall {
            state.site.next = state.site.next.max(Some(instant(next)));
        }
        state.site.interval = state
            .site
            .interval
            .max(Duration::from_micros(interval).min(self.pace.longest_wait));
        if state.site.recent.is_empty() {
            state.site.recent.extend(
                recent
                    .iter()
                    .take(RECENT)
                    .copied()
                    .map(|d| d.min(self.pace.longest_wait)),
            );
        }
        let mut old = state.releases.drain().map(|t| t.0).collect::<Vec<_>>();
        old.sort_unstable_by(|a, b| b.cmp(a));
        let mut saved = releases
            .iter()
            .filter(|&&t| t > wall)
            .map(|&t| instant(t))
            .collect::<Vec<_>>();
        saved.sort_unstable_by(|a, b| b.cmp(a));
        old.resize(old.len().max(saved.len()), now);
        for (a, b) in old.iter_mut().zip(saved) {
            *a = (*a).max(b);
        }
        state.releases.extend(old.into_iter().map(Reverse));
    }

    pub async fn start(&self) -> Place<'_> {
        let _turn = self.turn.lock().await;
        loop {
            let wake = {
                let mut state = self.state.lock().unwrap();
                let now = Instant::now();
                while state.releases.peek().is_some_and(|t| t.0 <= now) {
                    state.releases.pop();
                }
                if state.active.len() + state.releases.len() >= self.limit {
                    state.releases.peek().map(|t| t.0)
                } else if state.site.next.is_some_and(|next| next > now) {
                    state.site.next
                } else {
                    state.serial += 1;
                    let id = state.serial;
                    let prev_next = state.site.next;
                    let set_next = now + state.site.interval;
                    state.active.insert(id, None);
                    state.site.next = Some(set_next);
                    return Place {
                        frontier: self,
                        id,
                        prev_next,
                        set_next,
                        unused: false,
                    };
                }
            };
            if let Some(when) = wake {
                tokio::select! {
                    _ = tokio::time::sleep_until(when) => (),
                    _ = self.changed.notified() => (),
                }
            } else {
                self.changed.notified().await;
            }
        }
    }
}

impl Place<'_> {
    pub fn lent(&mut self, until: Instant) {
        self.frontier
            .state
            .lock()
            .unwrap()
            .active
            .insert(self.id, Some(until));
    }

    pub fn unused(mut self) {
        self.unused = true;
        let mut state = self.frontier.state.lock().unwrap();
        state.active.remove(&self.id);
        if state.site.next == Some(self.set_next) {
            state.site.next = self.prev_next;
        }
        self.frontier.changed.notify_one();
    }

    pub fn lost(self) {
        self.frontier
            .state
            .lock()
            .unwrap()
            .active
            .insert(self.id, None);
    }

    pub fn finish(self, outcome: Outcome) {
        let mut state = self.frontier.state.lock().unwrap();
        state.active.insert(self.id, None);
        let next = state.site.next;
        let strained = state
            .site
            .record(self.frontier.pace, Instant::now(), outcome);
        state.site.next = if strained {
            next.max(state.site.next)
        } else {
            next
        };
    }
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        if self.unused {
            return;
        }
        let mut state = self.frontier.state.lock().unwrap();
        let until = state.active.remove(&self.id).unwrap();
        let end = until.unwrap_or_else(Instant::now).max(Instant::now());
        state.releases.push(Reverse(end + Duration::from_secs(1)));
        self.frontier.changed.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::{advance, timeout};
    const OK: Outcome = Outcome::Answered(Duration::ZERO);

    #[tokio::test(start_paused = true)]
    async fn a_restored_loan_holds_its_place_until_the_saved_deadline() {
        let pace = FrontierPace::new(1.try_into().unwrap());
        let mut loan = pace.start().await;
        loan.lent(Instant::now() + Duration::from_secs(20));
        let (next, interval, recent, releases) = pace.snapshot();
        let restored = FrontierPace::new(1.try_into().unwrap());
        restored.restore(0, next, interval, &recent, &releases);
        let before = Instant::now();
        restored.start().await.finish(OK);
        assert!((20..=21).contains(&before.elapsed().as_secs()));
    }

    #[tokio::test(start_paused = true)]
    async fn a_late_answer_and_a_lost_loan_each_keep_their_place() {
        let pace = FrontierPace::new(1.try_into().unwrap());
        let other = FrontierPace::new(1.try_into().unwrap());
        for answered in [true, false] {
            let mut place = pace.start().await;
            let end = Instant::now() + Duration::from_secs(120);
            place.lent(end);
            assert!(
                timeout(Duration::from_millis(1), other.start())
                    .await
                    .is_ok()
            );
            if answered {
                advance(Duration::from_millis(119990)).await;
                place.finish(OK);
            } else {
                drop(place);
            }
            let next = pace.start().await;
            assert_eq!(
                Instant::now(),
                end + Duration::from_millis(if answered { 990 } else { 1000 })
            );
            next.finish(OK);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_success_cannot_cancel_retry_after() {
        let pace = FrontierPace::new(100.try_into().unwrap());
        let first = pace.start().await;
        let second = pace.start().await;
        let now = Instant::now();
        first.finish(Outcome::Strained(Some(Duration::from_secs(3600))));
        second.finish(OK);
        pace.start().await.finish(OK);
        assert_eq!(now.elapsed(), Duration::from_secs(900));
    }

    #[tokio::test(start_paused = true)]
    async fn unused_place_releases_immediately_even_after_lent() {
        let pace = FrontierPace::new(1.try_into().unwrap());
        let start = Instant::now();
        let mut place = pace.start().await;
        place.lent(start + Duration::from_secs(85));
        place.unused();
        let next = pace.start().await;
        assert_eq!(start.elapsed(), Duration::ZERO);
        next.finish(OK);
    }
}
