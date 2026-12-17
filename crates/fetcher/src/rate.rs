mod frontier;
pub use frontier::{FrontierPace, Place};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use reqwest::header::{HeaderMap, RETRY_AFTER};
use tokio::sync::{Mutex as SiteLock, OwnedMutexGuard};
use tokio::time::Instant;

const RECENT: usize = 10;
const ENOUGH_TO_JUDGE: usize = 5;
const SLOW_FACTOR: u32 = 3;
const SLOW_MARGIN: Duration = Duration::from_millis(100);
const RECOVERY_STEPS: u32 = 10;

#[derive(Clone, Copy, Debug)]
pub struct Pace {
    pub interval: Duration,
    pub longest_wait: Duration,
}

impl Default for Pace {
    fn default() -> Pace {
        Pace {
            interval: Duration::from_secs(1),
            longest_wait: Duration::from_secs(15 * 60),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Outcome {
    Answered(Duration),
    Strained(Option<Duration>),
}

pub struct Sites {
    pace: Pace,
    sites: Mutex<HashMap<String, Arc<SiteLock<Site>>>>,
}

pub struct Slot {
    site: OwnedMutexGuard<Site>,
    pace: Pace,
    settled: bool,
}

struct Site {
    interval: Duration,
    next: Option<Instant>,
    recent: VecDeque<Duration>,
}

impl Sites {
    pub fn new(pace: Pace) -> Sites {
        Sites {
            pace,
            sites: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn ready(&self, name: &str) -> bool {
        let sites = self.sites.lock().unwrap_or_else(|e| e.into_inner());
        sites.get(name).is_none_or(|lock| {
            lock.try_lock().is_ok_and(|site| {
                site.next
                    .is_none_or(|next| next <= Instant::now() + self.pace.interval)
            })
        })
    }

    pub async fn slot(&self, site: &str) -> Slot {
        let lock = {
            let mut sites = self
                .sites
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            sites
                .entry(site.to_owned())
                .or_insert_with(|| {
                    Arc::new(SiteLock::new(Site {
                        interval: self.pace.interval,
                        next: None,
                        recent: VecDeque::new(),
                    }))
                })
                .clone()
        };
        let site = lock.lock_owned().await;
        if let Some(next) = site.next {
            tokio::time::sleep_until(next).await;
        }
        Slot {
            site,
            pace: self.pace,
            settled: false,
        }
    }
}

impl Slot {
    pub fn lent(&mut self, until: Instant) {
        self.site.next = Some(until);
    }
    pub fn finish(mut self, outcome: Outcome) {
        self.site.record(self.pace, Instant::now(), outcome);
        self.settled = true;
    }

    pub(crate) fn unused(mut self) {
        self.settled = true;
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        if !self.settled {
            self.site.next = Some(
                self.site
                    .next
                    .unwrap_or_else(Instant::now)
                    .max(Instant::now() + self.site.interval),
            );
        }
    }
}

impl Site {
    fn record(&mut self, pace: Pace, now: Instant, outcome: Outcome) -> bool {
        let (strained, asked) = match outcome {
            Outcome::Answered(took) => {
                let slow = self.is_slow(took);
                self.recent.push_back(took);
                if self.recent.len() > RECENT {
                    self.recent.pop_front();
                }
                (slow, None)
            }
            Outcome::Strained(asked) => (true, asked),
        };
        let wait = if strained {
            self.interval = (self.interval * 2).clamp(pace.interval, pace.longest_wait);
            asked
                .unwrap_or_default()
                .max(self.interval)
                .min(pace.longest_wait)
        } else {
            self.interval -= (self.interval - pace.interval) / RECOVERY_STEPS;
            self.interval
        };
        self.next = Some(now + wait);
        strained
    }

    fn is_slow(&self, took: Duration) -> bool {
        if self.recent.len() < ENOUGH_TO_JUDGE {
            return false;
        }
        let mut recent: Vec<Duration> = self.recent.iter().copied().collect();
        recent.sort();
        let median = recent[recent.len() / 2];
        took > median * SLOW_FACTOR && took > median + SLOW_MARGIN
    }
}

pub(crate) fn retry_after(headers: &HeaderMap, now: SystemTime) -> Option<Duration> {
    let value = headers.get(RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(Duration::from_secs(seconds));
    }
    let at = httpdate::parse_http_date(value).ok()?;
    Some(at.duration_since(now).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    fn pace() -> Pace {
        Pace {
            interval: SECOND,
            longest_wait: Duration::from_secs(60),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_busy_site_and_a_long_backoff_decline_help_until_the_normal_interval() {
        let sites = Sites::new(pace());
        let slot = sites.slot("example.com").await;
        assert!(!sites.ready("example.com"));
        slot.finish(Outcome::Strained(Some(SECOND * 40)));
        assert!(!sites.ready("example.com"));
        assert!(sites.ready("other.test"));
        tokio::time::advance(SECOND * 39).await;
        assert!(sites.ready("example.com"));
        let start = Instant::now();
        sites.slot("example.com").await.unused();
        assert_eq!(start.elapsed(), SECOND);
    }

    #[tokio::test(start_paused = true)]
    async fn the_first_request_goes_at_once_and_the_next_waits_the_interval() {
        let sites = Sites::new(pace());
        let start = Instant::now();
        sites
            .slot("example.com")
            .await
            .finish(Outcome::Answered(Duration::ZERO));
        assert_eq!(start.elapsed(), Duration::ZERO);
        sites
            .slot("example.com")
            .await
            .finish(Outcome::Answered(Duration::ZERO));
        assert_eq!(start.elapsed(), SECOND);
    }

    #[tokio::test(start_paused = true)]
    async fn sites_do_not_wait_for_each_other() {
        let sites = Sites::new(pace());
        let start = Instant::now();
        sites
            .slot("example.com")
            .await
            .finish(Outcome::Answered(Duration::ZERO));
        sites
            .slot("example.org")
            .await
            .finish(Outcome::Answered(Duration::ZERO));
        assert_eq!(start.elapsed(), Duration::ZERO);
    }

    #[tokio::test(start_paused = true)]
    async fn one_site_has_one_request_at_a_time() {
        let sites = Arc::new(Sites::new(pace()));
        let first = sites.slot("example.com").await;
        let waiting = tokio::spawn({
            let sites = sites.clone();
            async move {
                let _slot = sites.slot("example.com").await;
                Instant::now()
            }
        });
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert!(!waiting.is_finished());
        let finished = Instant::now();
        first.finish(Outcome::Answered(Duration::from_secs(5)));
        assert_eq!(waiting.await.unwrap(), finished + SECOND);
    }

    #[tokio::test(start_paused = true)]
    async fn a_fetch_given_up_midway_holds_the_next_one_back_from_that_moment() {
        let sites = Sites::new(pace());
        let start = Instant::now();
        let abandoned = sites.slot("example.com").await;
        tokio::time::sleep(Duration::from_secs(2)).await;
        drop(abandoned);
        sites
            .slot("example.com")
            .await
            .finish(Outcome::Answered(Duration::ZERO));
        assert_eq!(start.elapsed(), Duration::from_secs(3));
    }

    #[tokio::test(start_paused = true)]
    async fn a_slot_that_sent_nothing_leaves_the_pace_as_it_was() {
        let sites = Sites::new(pace());
        let start = Instant::now();
        sites.slot("example.com").await.unused();
        sites.slot("example.com").await.unused();
        assert_eq!(start.elapsed(), Duration::ZERO);
        sites
            .slot("example.com")
            .await
            .finish(Outcome::Answered(Duration::ZERO));
        sites.slot("example.com").await.unused();
        assert_eq!(start.elapsed(), SECOND);
    }

    fn site() -> Site {
        Site {
            interval: SECOND,
            next: None,
            recent: VecDeque::new(),
        }
    }

    #[test]
    fn strain_doubles_the_interval_up_to_the_longest_wait() {
        let mut site = site();
        let now = Instant::now();
        for expected in [2, 4, 8, 16, 32, 60, 60] {
            site.record(pace(), now, Outcome::Strained(None));
            assert_eq!(site.interval, Duration::from_secs(expected));
            assert_eq!(site.next, Some(now + Duration::from_secs(expected)));
        }
    }

    #[test]
    fn a_retry_after_is_honoured_and_capped() {
        let mut site = site();
        let now = Instant::now();
        site.record(
            pace(),
            now,
            Outcome::Strained(Some(Duration::from_secs(10))),
        );
        assert_eq!(site.next, Some(now + Duration::from_secs(10)));
        assert_eq!(site.interval, Duration::from_secs(2));
        site.record(
            pace(),
            now,
            Outcome::Strained(Some(Duration::from_secs(99_999_999))),
        );
        assert_eq!(site.next, Some(now + Duration::from_secs(60)));
    }

    #[test]
    fn each_answer_moves_a_tenth_of_the_way_back_to_the_ceiling() {
        let mut site = site();
        let now = Instant::now();
        site.interval = Duration::from_secs(11);
        site.record(pace(), now, Outcome::Answered(Duration::ZERO));
        assert_eq!(site.interval, Duration::from_secs(10));
        for _ in 0..200 {
            site.record(pace(), now, Outcome::Answered(Duration::ZERO));
        }
        assert!(site.interval >= SECOND);
        assert!(site.interval < SECOND + Duration::from_millis(1));
    }

    #[test]
    fn a_jump_in_response_time_counts_as_strain() {
        let mut site = site();
        let now = Instant::now();
        let ms = Duration::from_millis;
        for took in [200, 210, 190, 205, 195] {
            site.record(pace(), now, Outcome::Answered(ms(took)));
        }
        assert_eq!(site.interval, SECOND);
        site.record(pace(), now, Outcome::Answered(ms(500)));
        assert_eq!(site.interval, SECOND);
        site.record(pace(), now, Outcome::Answered(ms(900)));
        assert_eq!(site.interval, Duration::from_secs(2));
    }

    #[test]
    fn small_jumps_on_fast_sites_are_noise() {
        let mut site = site();
        let now = Instant::now();
        for _ in 0..5 {
            site.record(pace(), now, Outcome::Answered(Duration::from_millis(5)));
        }
        site.record(pace(), now, Outcome::Answered(Duration::from_millis(60)));
        assert_eq!(site.interval, SECOND);
    }

    #[test]
    fn retry_after_comes_in_seconds_or_as_a_date() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let headers = |value: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(RETRY_AFTER, value.parse().unwrap());
            headers
        };
        assert_eq!(
            retry_after(&headers("120"), now),
            Some(Duration::from_secs(120))
        );
        let later = httpdate::fmt_http_date(now + Duration::from_secs(30));
        assert_eq!(
            retry_after(&headers(&later), now),
            Some(Duration::from_secs(30))
        );
        let earlier = httpdate::fmt_http_date(now - Duration::from_secs(30));
        assert_eq!(retry_after(&headers(&earlier), now), Some(Duration::ZERO));
        assert_eq!(retry_after(&headers("soon"), now), None);
        assert_eq!(retry_after(&HeaderMap::new(), now), None);
    }
}
