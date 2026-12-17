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
    active: usize,
    releases: BinaryHeap<Reverse<Instant>>,
}

pub struct Place<'a> {
    frontier: &'a FrontierPace,
    until: Option<Instant>,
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
                active: 0,
                releases: BinaryHeap::new(),
            }),
        }
    }

    pub fn wait_until(&self, until: Instant) {
        let mut state = self.state.lock().unwrap();
        state.site.next = state.site.next.max(Some(until));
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
                if state.active + state.releases.len() >= self.limit {
                    state.releases.peek().map(|t| t.0)
                } else if state.site.next.is_some_and(|next| next > now) {
                    state.site.next
                } else {
                    state.active += 1;
                    state.site.next = Some(now + state.site.interval);
                    return Place {
                        frontier: self,
                        until: None,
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
        self.until = Some(until);
    }

    pub fn finish(mut self, outcome: Outcome) {
        self.until = None;
        let mut state = self.frontier.state.lock().unwrap();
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
        let mut state = self.frontier.state.lock().unwrap();
        state.active -= 1;
        let end = self.until.unwrap_or_else(Instant::now).max(Instant::now());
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
}
