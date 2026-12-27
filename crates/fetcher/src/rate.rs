mod frontier;
pub use frontier::{FrontierPace, PeerKey, Place};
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

const PEER_RATE_LIMIT_INITIAL: Duration = Duration::from_millis(200);
const PEER_BLOCK_INITIAL: Duration = Duration::from_secs(2);
const PEER_NETWORK_INITIAL: Duration = Duration::from_millis(250);
const PEER_CLEAR_BELOW: Duration = Duration::from_millis(10);
const PEER_RECOVERY_NUM: u32 = 9;
const PEER_RECOVERY_DEN: u32 = 10;
const CONSECUTIVE_FORBIDDEN: u32 = 3;
const CONSECUTIVE_NETWORK: u32 = 2;
const PEER_STREAK_TTL: Duration = Duration::from_secs(5 * 60);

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
    Neutral,
    RateLimited(Option<Duration>),
    Blocked,
    Overloaded(Option<Duration>),
    ServerError,
    NetworkError,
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
        let (strained, asked, recover) = match outcome {
            Outcome::Answered(took) => {
                let slow = self.is_slow(took);
                self.recent.push_back(took);
                if self.recent.len() > RECENT {
                    self.recent.pop_front();
                }
                (slow, None, !slow)
            }
            Outcome::Neutral => (false, None, false),
            Outcome::RateLimited(asked) | Outcome::Overloaded(asked) => (true, asked, false),
            Outcome::Blocked | Outcome::ServerError | Outcome::NetworkError => (true, None, false),
        };
        let wait = if strained {
            self.interval = (self.interval * 2).clamp(pace.interval, pace.longest_wait);
            asked
                .unwrap_or_default()
                .max(self.interval)
                .min(pace.longest_wait)
        } else {
            if recover {
                self.interval -= (self.interval - pace.interval) / RECOVERY_STEPS;
            }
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

struct PeerSite {
    interval: Duration,
    next: Option<Instant>,
    forbidden_streak: u32,
    network_streak: u32,
    last_event: Instant,
}

impl PeerSite {
    fn new(now: Instant) -> Self {
        Self {
            interval: Duration::ZERO,
            next: None,
            forbidden_streak: 0,
            network_streak: 0,
            last_event: now,
        }
    }

    fn expire(&mut self, now: Instant) {
        if self.next.is_some_and(|next| next <= now) {
            self.next = None;
        }
        if now.saturating_duration_since(self.last_event) >= PEER_STREAK_TTL {
            self.forbidden_streak = 0;
            self.network_streak = 0;
            if self.next.is_none() {
                self.interval = Duration::ZERO;
            }
        }
    }

    fn is_clean(&self, now: Instant) -> bool {
        self.interval.is_zero()
            && self.forbidden_streak == 0
            && self.network_streak == 0
            && self.next.is_none_or(|next| next <= now)
    }
}

pub struct PeerSites {
    longest_wait: Duration,
    sites: Mutex<HashMap<String, PeerSite>>,
}

impl PeerSites {
    pub fn new(longest_wait: Duration) -> Self {
        Self {
            longest_wait,
            sites: Mutex::new(HashMap::new()),
        }
    }

    pub fn cooldown(&self, site: &str) -> Option<Duration> {
        self.cooldown_at(site, Instant::now())
    }

    fn cooldown_at(&self, site: &str, now: Instant) -> Option<Duration> {
        let mut sites = self.sites.lock().unwrap_or_else(|e| e.into_inner());
        let entry = sites.get_mut(site)?;
        entry.expire(now);
        if let Some(next) = entry.next
            && next > now
        {
            return Some(next.duration_since(now));
        }
        if entry.is_clean(now) {
            sites.remove(site);
        }
        None
    }

    pub fn try_take(&self, site: &str) -> Result<(), Duration> {
        self.try_take_at(site, Instant::now())
    }

    fn try_take_at(&self, site: &str, now: Instant) -> Result<(), Duration> {
        let mut sites = self.sites.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = sites.get_mut(site) else {
            return Ok(());
        };
        entry.expire(now);
        if let Some(next) = entry.next
            && next > now
        {
            return Err(next.duration_since(now));
        }
        if !entry.interval.is_zero() {
            entry.next = Some(now + entry.interval);
            entry.last_event = now;
        } else if entry.is_clean(now) {
            sites.remove(site);
        }
        Ok(())
    }

    pub fn record(&self, site: &str, outcome: Outcome, forbidden: bool) -> Outcome {
        self.record_at(site, outcome, forbidden, Instant::now())
    }

    fn record_at(&self, site: &str, outcome: Outcome, forbidden: bool, now: Instant) -> Outcome {
        let mut sites = self.sites.lock().unwrap_or_else(|e| e.into_inner());
        if sites.len() > 64 {
            sites.retain(|_, entry| {
                entry.expire(now);
                !entry.is_clean(now)
            });
        }
        if !forbidden
            && matches!(
                outcome,
                Outcome::Answered(_)
                    | Outcome::Neutral
                    | Outcome::Overloaded(_)
                    | Outcome::ServerError
            )
            && !sites.contains_key(site)
        {
            return outcome;
        }
        let entry = sites
            .entry(site.to_owned())
            .or_insert_with(|| PeerSite::new(now));
        entry.expire(now);
        entry.last_event = now;
        let effective = if forbidden {
            entry.forbidden_streak += 1;
            if entry.forbidden_streak >= CONSECUTIVE_FORBIDDEN {
                Outcome::Blocked
            } else {
                Outcome::Neutral
            }
        } else {
            if !matches!(outcome, Outcome::Blocked) {
                entry.forbidden_streak = 0;
            }
            outcome
        };
        match effective {
            Outcome::Answered(_) => {
                entry.network_streak = 0;
                if !entry.interval.is_zero() {
                    entry.interval = entry.interval * PEER_RECOVERY_NUM / PEER_RECOVERY_DEN;
                    if entry.interval < PEER_CLEAR_BELOW {
                        entry.interval = Duration::ZERO;
                    }
                }
            }
            Outcome::RateLimited(asked) => {
                entry.network_streak = 0;
                entry.interval = if entry.interval.is_zero() {
                    PEER_RATE_LIMIT_INITIAL
                } else {
                    entry.interval.saturating_mul(2)
                }
                .min(self.longest_wait);
                let wait = asked
                    .unwrap_or_default()
                    .max(entry.interval)
                    .min(self.longest_wait);
                let until = now + wait;
                entry.next = Some(entry.next.map_or(until, |prev| prev.max(until)));
            }
            Outcome::Blocked => {
                entry.network_streak = 0;
                entry.interval = if entry.interval.is_zero() {
                    PEER_BLOCK_INITIAL
                } else {
                    entry.interval.saturating_mul(2)
                }
                .min(self.longest_wait);
                let until = now + entry.interval;
                entry.next = Some(entry.next.map_or(until, |prev| prev.max(until)));
            }
            Outcome::NetworkError => {
                entry.network_streak += 1;
                if entry.network_streak >= CONSECUTIVE_NETWORK {
                    entry.interval = if entry.interval.is_zero() {
                        PEER_NETWORK_INITIAL
                    } else {
                        entry.interval.saturating_mul(2)
                    }
                    .min(self.longest_wait);
                    let until = now + entry.interval;
                    entry.next = Some(entry.next.map_or(until, |prev| prev.max(until)));
                }
            }
            Outcome::Overloaded(_) | Outcome::ServerError | Outcome::Neutral => {}
        }
        if entry.is_clean(now) {
            sites.remove(site);
        }
        effective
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
            site.record(pace(), now, Outcome::Overloaded(None));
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
            Outcome::RateLimited(Some(Duration::from_secs(10))),
        );
        assert_eq!(site.next, Some(now + Duration::from_secs(10)));
        assert_eq!(site.interval, Duration::from_secs(2));
        site.record(
            pace(),
            now,
            Outcome::RateLimited(Some(Duration::from_secs(99_999_999))),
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

    #[tokio::test(start_paused = true)]
    async fn peer_sites_allow_concurrent_healthy_fetches_and_cool_down_on_rate_limit_or_block() {
        let sites = PeerSites::new(Duration::from_secs(60));
        assert_eq!(sites.cooldown("example.com"), None);
        assert_eq!(sites.try_take("example.com"), Ok(()));
        assert_eq!(sites.try_take("example.com"), Ok(()));
        assert_eq!(
            sites.record("example.com", Outcome::Overloaded(Some(SECOND * 10)), false),
            Outcome::Overloaded(Some(SECOND * 10))
        );
        assert_eq!(sites.try_take("example.com"), Ok(()));

        sites.record("example.com", Outcome::RateLimited(Some(SECOND * 5)), false);
        assert_eq!(sites.cooldown("example.com"), Some(SECOND * 5));
        assert_eq!(sites.try_take("example.com"), Err(SECOND * 5));
        assert_eq!(sites.try_take("other.test"), Ok(()));
        tokio::time::advance(SECOND * 5).await;
        assert_eq!(sites.cooldown("example.com"), None);
        assert_eq!(sites.cooldown("example.com"), None);
        assert_eq!(sites.try_take("example.com"), Ok(()));
        assert_eq!(sites.try_take("example.com"), Err(PEER_RATE_LIMIT_INITIAL));

        for _ in 0..40 {
            tokio::time::advance(SECOND).await;
            assert_eq!(sites.try_take("example.com"), Ok(()));
            sites.record(
                "example.com",
                Outcome::Answered(Duration::from_millis(20)),
                false,
            );
        }
        assert_eq!(sites.try_take("example.com"), Ok(()));
        assert_eq!(sites.try_take("example.com"), Ok(()));
    }

    #[tokio::test(start_paused = true)]
    async fn isolated_403_is_neutral_and_old_streaks_expire() {
        let sites = PeerSites::new(Duration::from_secs(60));
        assert_eq!(
            sites.record("example.com", Outcome::Neutral, true),
            Outcome::Neutral
        );
        assert_eq!(
            sites.record("example.com", Outcome::Neutral, true),
            Outcome::Neutral
        );
        tokio::time::advance(PEER_STREAK_TTL + SECOND).await;
        assert_eq!(
            sites.record("example.com", Outcome::Neutral, true),
            Outcome::Neutral
        );
        assert_eq!(
            sites.record("example.com", Outcome::Neutral, true),
            Outcome::Neutral
        );
        assert_eq!(
            sites.record("example.com", Outcome::Neutral, true),
            Outcome::Blocked
        );
        assert_eq!(sites.try_take("example.com"), Err(PEER_BLOCK_INITIAL));
    }
}
