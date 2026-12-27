use super::*;
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BinaryHeap, HashMap, HashSet, VecDeque},
    num::NonZeroU32,
};
use tokio::sync::Notify;

pub type PeerKey = [u8; 32];

const INITIAL_RATE: f64 = 10.0;
const MIN_RATE: f64 = 0.1;
const COLD_START_PROBES: usize = 5;
const MAX_IN_FLIGHT: usize = 1000;
const LONGEST_WAIT: Duration = Duration::from_secs(15 * 60);
const WINDOW: Duration = Duration::from_secs(1);
const ACTIVE_PEER_WINDOW: Duration = Duration::from_secs(10);
const ESCALATION_WINDOW: Duration = Duration::from_secs(30);
const ESCALATION_SECS: u64 = 30;
const ESCALATION_PEERS: usize = 2;
const MAX_TRACKED_PEERS: usize = 256;
const LATENCY_SAMPLES: u32 = 5;
const SHORT_ALPHA: f64 = 0.3;
const LONG_ALPHA: f64 = 0.05;
const LEASE_ALPHA: f64 = 0.2;
const SHARE_ALPHA: f64 = 0.2;
const LATENCY_RATIO: f64 = 1.5;
const LATENCY_MARGIN_SECS: f64 = 0.100;
const LATENCY_TRIM: f64 = 0.8;
const ERROR_CUT: f64 = 0.5;
const SLOW_START_GROW: f64 = 2.0;
const AVOIDANCE_FRACTION: f64 = 0.1;
const AVOIDANCE_MIN_STEP: f64 = 0.1;
const UTILISATION_RATIO: f64 = 0.5;
const HEADROOM: f64 = 2.0;

pub struct FrontierPace {
    ceiling: f64,
    min_rate: f64,
    longest_wait: Duration,
    turn: SiteLock<()>,
    changed: Notify,
    state: Mutex<State>,
}

struct PeerLatency {
    samples: u32,
    short_ema: f64,
    long_ema: f64,
    last_seen: Instant,
}

impl PeerLatency {
    fn new(ttfb: f64, now: Instant) -> Self {
        Self {
            samples: 1,
            short_ema: ttfb,
            long_ema: ttfb,
            last_seen: now,
        }
    }

    fn record(&mut self, ttfb: f64, now: Instant) {
        self.samples = self.samples.saturating_add(1);
        self.last_seen = now;
        if self.samples <= LATENCY_SAMPLES {
            let n = f64::from(self.samples);
            let mean = self.long_ema + (ttfb - self.long_ema) / n;
            self.short_ema = mean;
            self.long_ema = mean;
            return;
        }
        self.short_ema = self.short_ema * (1.0 - SHORT_ALPHA) + ttfb * SHORT_ALPHA;
        let baseline_input = if self.short_ema > self.long_ema * LATENCY_RATIO {
            ttfb.min(self.long_ema * LATENCY_RATIO)
        } else {
            ttfb
        };
        self.long_ema = self.long_ema * (1.0 - LONG_ALPHA) + baseline_input * LONG_ALPHA;
    }

    fn is_inflated(&self) -> bool {
        self.samples >= LATENCY_SAMPLES
            && self.short_ema > self.long_ema * LATENCY_RATIO
            && (self.short_ema - self.long_ema) > LATENCY_MARGIN_SECS
    }
}

struct State {
    anchor: Instant,
    rate: f64,
    slow_start: bool,
    next: Option<Instant>,
    paused_until: Option<Instant>,
    window_start: Instant,
    window_ok: u32,
    backoff_epoch: u64,
    last_site_backoff: Option<Instant>,
    completed: u64,
    http_lease_ema: Option<f64>,
    browser_lease_ema: Option<f64>,
    browser_share: f64,
    peers: HashMap<PeerKey, PeerLatency>,
    peer_limits: Vec<(PeerKey, Instant)>,
    buckets: VecDeque<(u64, u32, u32)>,
    network_errors: Vec<(PeerKey, Instant)>,
    active: BTreeMap<u64, Option<Instant>>,
    serial: u64,
    charged_total: u64,
    restored: BinaryHeap<Reverse<Instant>>,
    charged: BinaryHeap<Reverse<Instant>>,
}

pub struct Place<'a> {
    frontier: &'a FrontierPace,
    id: u64,
    started_at: Instant,
    epoch: u64,
    expected_browser: bool,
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

fn rate_to_interval(rate: f64, longest_wait: Duration) -> Duration {
    if rate <= 0.0 {
        return longest_wait;
    }
    Duration::from_secs_f64(1.0 / rate).min(longest_wait)
}

impl State {
    fn interval(&self, longest_wait: Duration) -> Duration {
        rate_to_interval(self.rate, longest_wait)
    }

    fn prune(&mut self, now: Instant) {
        if self.paused_until.is_some_and(|until| until <= now) {
            self.paused_until = None;
        }
        while self.restored.peek().is_some_and(|t| t.0 <= now) {
            self.restored.pop();
        }
        while self.charged.peek().is_some_and(|t| t.0 <= now) {
            self.charged.pop();
        }
    }

    fn effective_next(&self) -> Option<Instant> {
        match (self.next, self.paused_until) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        }
    }

    fn in_flight_limit(&self, ceiling: f64) -> usize {
        let cold = COLD_START_PROBES.min(ceiling.ceil() as usize).max(1);
        let floor = if self.rate < 1.0 { 1 } else { cold };
        if self.completed == 0 {
            return floor;
        }
        let http = self.http_lease_ema.unwrap_or(0.1);
        let browser = self.browser_lease_ema.unwrap_or(http);
        let expected = self.browser_share * browser + (1.0 - self.browser_share) * http;
        let needed = (self.rate * expected * HEADROOM).ceil() as usize;
        let cap = if ceiling < 2.0 { 1 } else { MAX_IN_FLIGHT };
        needed.clamp(floor, cap)
    }

    fn record_lease(&mut self, expected_browser: bool, duration: Duration) {
        let secs = duration.as_secs_f64().max(0.001);
        self.completed = self.completed.saturating_add(1);
        let target = if expected_browser { 1.0 } else { 0.0 };
        if self.completed == 1 {
            self.browser_share = target;
        } else {
            self.browser_share = self.browser_share * (1.0 - SHARE_ALPHA) + target * SHARE_ALPHA;
        }
        let slot = if expected_browser {
            &mut self.browser_lease_ema
        } else {
            &mut self.http_lease_ema
        };
        *slot = Some(match *slot {
            Some(prev) => prev * (1.0 - LEASE_ALPHA) + secs * LEASE_ALPHA,
            None => secs,
        });
    }

    fn site_latency_inflated(&self, now: Instant) -> bool {
        let mut active = 0usize;
        let mut inflated = 0usize;
        for latency in self.peers.values() {
            if now.saturating_duration_since(latency.last_seen) <= ACTIVE_PEER_WINDOW {
                active += 1;
                if latency.is_inflated() {
                    inflated += 1;
                }
            }
        }
        (active == 1 && inflated == 1)
            || (active >= 2 && inflated >= ESCALATION_PEERS && inflated * 2 >= active)
    }

    fn can_backoff(&self, epoch: u64) -> bool {
        self.backoff_epoch == epoch
    }

    fn apply_cut(
        &mut self,
        factor: f64,
        min_rate: f64,
        longest_wait: Duration,
        now: Instant,
        asked: Option<Duration>,
    ) {
        self.slow_start = false;
        self.rate = (self.rate * factor).max(min_rate);
        self.backoff_epoch = self.backoff_epoch.wrapping_add(1);
        self.last_site_backoff = Some(now);
        let wait = asked
            .unwrap_or_default()
            .max(self.interval(longest_wait))
            .min(longest_wait);
        let until = now + wait;
        self.paused_until = Some(self.paused_until.map_or(until, |prev| prev.max(until)));
        self.next = Some(self.next.map_or(until, |prev| prev.max(until)));
    }

    fn apply_wait(&mut self, asked: Duration, longest_wait: Duration, now: Instant) {
        let until = now + asked.min(longest_wait);
        self.paused_until = Some(self.paused_until.map_or(until, |prev| prev.max(until)));
        self.next = Some(self.next.map_or(until, |prev| prev.max(until)));
    }

    fn evict_stale_peers(&mut self) {
        if self.peers.len() <= MAX_TRACKED_PEERS {
            return;
        }
        if let Some((&oldest, _)) = self.peers.iter().min_by_key(|(_, p)| p.last_seen) {
            self.peers.remove(&oldest);
        }
    }

    fn active_healthy_peers(&self, now: Instant, excluding: PeerKey) -> usize {
        self.peers
            .iter()
            .filter(|&(&id, p)| {
                id != excluding && now.saturating_duration_since(p.last_seen) <= ACTIVE_PEER_WINDOW
            })
            .count()
    }

    fn bucket_sec(&self, now: Instant) -> u64 {
        now.saturating_duration_since(self.anchor).as_secs()
    }

    fn prune_buckets(&mut self, now: Instant) {
        let sec = self.bucket_sec(now);
        while self
            .buckets
            .front()
            .is_some_and(|&(s, _, _)| sec.saturating_sub(s) > ESCALATION_SECS)
        {
            self.buckets.pop_front();
        }
    }

    fn bump_bucket(&mut self, now: Instant, is_error: bool) {
        let sec = self.bucket_sec(now);
        self.prune_buckets(now);
        if let Some(last) = self.buckets.back_mut()
            && last.0 == sec
        {
            if is_error {
                last.2 = last.2.saturating_add(1);
            } else {
                last.1 = last.1.saturating_add(1);
            }
            return;
        }
        let entry = if is_error { (sec, 0, 1) } else { (sec, 1, 0) };
        self.buckets.push_back(entry);
    }

    fn clear_bucket_errors(&mut self) {
        for bucket in &mut self.buckets {
            bucket.2 = 0;
        }
    }

    fn bucket_totals(&self) -> (u64, u64) {
        self.buckets.iter().fold((0u64, 0u64), |(ok, err), b| {
            (
                ok.saturating_add(u64::from(b.1)),
                err.saturating_add(u64::from(b.2)),
            )
        })
    }
}

impl FrontierPace {
    pub fn new(limit: NonZeroU32) -> Self {
        let ceiling = f64::from(limit.get());
        let min_rate = MIN_RATE.min(ceiling);
        let rate = INITIAL_RATE.min(ceiling);
        let now = Instant::now();
        Self {
            ceiling,
            min_rate,
            longest_wait: LONGEST_WAIT,
            turn: Default::default(),
            changed: Notify::new(),
            state: Mutex::new(State {
                anchor: now,
                rate,
                slow_start: true,
                next: None,
                paused_until: None,
                window_start: now,
                window_ok: 0,
                backoff_epoch: 0,
                last_site_backoff: None,
                completed: 0,
                http_lease_ema: None,
                browser_lease_ema: None,
                browser_share: 0.0,
                peers: HashMap::new(),
                peer_limits: Vec::new(),
                buckets: VecDeque::new(),
                network_errors: Vec::new(),
                active: Default::default(),
                serial: 0,
                charged_total: 0,
                restored: BinaryHeap::new(),
                charged: BinaryHeap::new(),
            }),
        }
    }

    pub fn in_flight_limit(&self) -> usize {
        self.state.lock().unwrap().in_flight_limit(self.ceiling)
    }

    pub fn rate(&self) -> f64 {
        self.state.lock().unwrap().rate
    }

    pub fn charged_total(&self) -> u64 {
        self.state.lock().unwrap().charged_total
    }

    pub fn next_wait(&self) -> Option<Duration> {
        let state = self.state.lock().unwrap();
        let now = Instant::now();
        state
            .effective_next()
            .filter(|&next| next > now)
            .map(|next| next.duration_since(now))
    }

    pub fn snapshot(&self) -> (i64, u64, Vec<i64>) {
        let mut state = self.state.lock().unwrap();
        let now = Instant::now();
        state.prune(now);
        let wall = wall_micros();
        let stamp =
            |t: Instant| wall.saturating_add(t.saturating_duration_since(now).as_micros() as i64);
        let releases = state
            .restored
            .iter()
            .map(|t| stamp(t.0))
            .chain(state.charged.iter().map(|t| stamp(t.0)))
            .chain(
                state
                    .active
                    .values()
                    .map(|until| stamp(until.unwrap_or(now).max(now) + Duration::from_secs(1))),
            )
            .collect();
        (
            state.effective_next().map_or(0, stamp),
            state.interval(self.longest_wait).as_nanos().div_ceil(1000) as u64,
            releases,
        )
    }

    pub fn restore(&self, checkpoint: i64, next: i64, interval: u64, releases: &[i64]) {
        let mut state = self.state.lock().unwrap();
        let fresh = state.completed == 0
            && state.last_site_backoff.is_none()
            && state.active.is_empty()
            && state.next.is_none()
            && state.restored.is_empty();
        let wall = wall_micros().max(checkpoint / 1000);
        let now = Instant::now();
        let instant = |t: i64| {
            now + Duration::from_micros(
                t.saturating_sub(wall)
                    .clamp(0, self.longest_wait.as_micros() as i64) as u64,
            )
        };
        if next > wall {
            let until = instant(next);
            state.paused_until = state.paused_until.max(Some(until));
            state.next = state.next.max(Some(until));
        }
        if interval > 0 {
            let restored_interval = Duration::from_micros(interval).min(self.longest_wait);
            let restored_rate =
                (1.0 / restored_interval.as_secs_f64()).clamp(self.min_rate, self.ceiling);
            if fresh {
                state.rate = restored_rate;
                state.slow_start = restored_rate >= INITIAL_RATE.min(self.ceiling);
            } else if restored_rate < state.rate {
                state.rate = restored_rate;
                state.slow_start = false;
            }
        }
        let mut old = state.restored.drain().map(|t| t.0).collect::<Vec<_>>();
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
        state.restored.extend(old.into_iter().map(Reverse));
        self.changed.notify_waiters();
    }

    pub async fn wait_ready(&self) {
        loop {
            let notified = self.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let wake = {
                let mut state = self.state.lock().unwrap();
                let now = Instant::now();
                state.prune(now);
                let limit = state.in_flight_limit(self.ceiling);
                if state.active.len() + state.restored.len() >= limit {
                    state.restored.peek().map(|t| t.0)
                } else if state.effective_next().is_some_and(|next| next > now) {
                    state.effective_next()
                } else {
                    return;
                }
            };
            if let Some(when) = wake {
                tokio::select! {
                    _ = tokio::time::sleep_until(when) => (),
                    _ = notified => (),
                }
            } else {
                notified.await;
            }
        }
    }

    pub fn try_start(&self, expected_browser: bool) -> Option<Place<'_>> {
        let mut state = self.state.lock().unwrap();
        let now = Instant::now();
        state.prune(now);
        let limit = state.in_flight_limit(self.ceiling);
        if state.active.len() + state.restored.len() >= limit
            || state.effective_next().is_some_and(|next| next > now)
        {
            return None;
        }
        state.serial += 1;
        let id = state.serial;
        let prev_next = state.next;
        let set_next = now + state.interval(self.longest_wait);
        let epoch = state.backoff_epoch;
        state.active.insert(id, None);
        state.next = Some(set_next);
        Some(Place {
            frontier: self,
            id,
            started_at: now,
            epoch,
            expected_browser,
            prev_next,
            set_next,
            unused: false,
        })
    }

    pub async fn start(&self, expected_browser: bool) -> Place<'_> {
        let _turn = self.turn.lock().await;
        loop {
            self.wait_ready().await;
            if let Some(place) = self.try_start(expected_browser) {
                return place;
            }
        }
    }

    fn record(
        &self,
        peer: PeerKey,
        started_at: Instant,
        epoch: u64,
        expected_browser: bool,
        outcome: Outcome,
    ) {
        let mut state = self.state.lock().unwrap();
        let now = Instant::now();
        state.prune_buckets(now);
        match outcome {
            Outcome::Answered(ttfb) => {
                state.record_lease(expected_browser, now.saturating_duration_since(started_at));
                state.bump_bucket(now, false);
                let ttfb_secs = ttfb.as_secs_f64();
                let peer_entry = state
                    .peers
                    .entry(peer)
                    .and_modify(|p| p.record(ttfb_secs, now))
                    .or_insert_with(|| PeerLatency::new(ttfb_secs, now));
                let reporting_inflated = peer_entry.is_inflated();
                state.evict_stale_peers();
                state.window_ok = state.window_ok.saturating_add(1);
                if reporting_inflated && state.site_latency_inflated(now) {
                    if state.can_backoff(epoch) {
                        state.apply_cut(LATENCY_TRIM, self.min_rate, self.longest_wait, now, None);
                    }
                    state.window_start = now;
                    state.window_ok = 0;
                } else {
                    let min_samples = (COLD_START_PROBES as u32)
                        .min(self.ceiling.ceil() as u32)
                        .max(1);
                    let eval_window =
                        WINDOW.max(Duration::from_secs_f64(f64::from(min_samples) / state.rate));
                    let elapsed = now.saturating_duration_since(state.window_start);
                    if elapsed >= WINDOW && state.window_ok >= min_samples {
                        let observed = f64::from(state.window_ok) / elapsed.as_secs_f64().max(1.0);
                        let quiet = state
                            .last_site_backoff
                            .is_none_or(|t| now.saturating_duration_since(t) >= WINDOW);
                        let (_, recent_errors) = state.bucket_totals();
                        if recent_errors == 0
                            && quiet
                            && observed >= state.rate * UTILISATION_RATIO
                            && state.rate < self.ceiling
                        {
                            if state.slow_start {
                                state.rate = (state.rate * SLOW_START_GROW).min(self.ceiling);
                            } else {
                                let step =
                                    (state.rate * AVOIDANCE_FRACTION).max(AVOIDANCE_MIN_STEP);
                                state.rate = (state.rate + step).min(self.ceiling);
                            }
                        }
                        state.window_start = now;
                        state.window_ok = 0;
                    } else if elapsed >= eval_window.saturating_mul(2) {
                        state.window_start = now;
                        state.window_ok = 1;
                    }
                }
            }
            Outcome::Neutral => {}
            Outcome::RateLimited(_) | Outcome::Blocked => {
                state
                    .peer_limits
                    .retain(|&(_, at)| now.saturating_duration_since(at) <= ESCALATION_WINDOW);
                state.peer_limits.push((peer, now));
                let distinct: HashSet<PeerKey> =
                    state.peer_limits.iter().map(|&(id, _)| id).collect();
                if distinct.len() >= ESCALATION_PEERS && state.can_backoff(epoch) {
                    state.apply_cut(ERROR_CUT, self.min_rate, self.longest_wait, now, None);
                    state.peer_limits.clear();
                    state.window_start = now;
                    state.window_ok = 0;
                }
            }
            Outcome::Overloaded(asked) => {
                if let Some(wait) = asked {
                    state.apply_wait(wait, self.longest_wait, now);
                }
                if state.can_backoff(epoch) {
                    state.apply_cut(ERROR_CUT, self.min_rate, self.longest_wait, now, asked);
                    state.window_start = now;
                    state.window_ok = 0;
                }
            }
            Outcome::ServerError => {
                state.bump_bucket(now, true);
                let (ok, errors) = state.bucket_totals();
                let total = ok.saturating_add(errors);
                if errors >= 2 && errors.saturating_mul(10) >= total && state.can_backoff(epoch) {
                    state.apply_cut(ERROR_CUT, self.min_rate, self.longest_wait, now, None);
                    state.clear_bucket_errors();
                    state.window_start = now;
                    state.window_ok = 0;
                }
            }
            Outcome::NetworkError => {
                state
                    .network_errors
                    .retain(|&(_, at)| now.saturating_duration_since(at) <= ACTIVE_PEER_WINDOW);
                state.network_errors.push((peer, now));
                let distinct: HashSet<PeerKey> =
                    state.network_errors.iter().map(|&(id, _)| id).collect();
                let others_healthy = state.active_healthy_peers(now, peer) > 0;
                let site_wide = distinct.len() >= ESCALATION_PEERS
                    || (!others_healthy && state.network_errors.len() >= 2);
                if site_wide && state.can_backoff(epoch) {
                    state.apply_cut(ERROR_CUT, self.min_rate, self.longest_wait, now, None);
                    state.network_errors.clear();
                    state.window_start = now;
                    state.window_ok = 0;
                }
            }
        }
        if state.in_flight_limit(self.ceiling) == 1 {
            let until = now + state.interval(self.longest_wait);
            state.next = Some(state.next.map_or(until, |prev| prev.max(until)));
        }
    }
}

impl Place<'_> {
    pub fn set_browser(&mut self, expected_browser: bool) {
        self.expected_browser = expected_browser;
    }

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
        if state.next == Some(self.set_next) {
            state.next = match (self.prev_next, state.paused_until) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            };
        }
        self.frontier.changed.notify_waiters();
    }

    pub fn lost(self) {
        self.frontier
            .state
            .lock()
            .unwrap()
            .active
            .insert(self.id, None);
    }

    pub fn finish(self, peer: PeerKey, outcome: Outcome) {
        self.frontier
            .state
            .lock()
            .unwrap()
            .active
            .insert(self.id, None);
        self.frontier.record(
            peer,
            self.started_at,
            self.epoch,
            self.expected_browser,
            outcome,
        );
    }
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        if self.unused {
            return;
        }
        let mut state = self.frontier.state.lock().unwrap();
        let until = state.active.remove(&self.id).unwrap();
        state.charged_total = state.charged_total.saturating_add(1);
        let now = Instant::now();
        let end = until.unwrap_or(now).max(now);
        let release = end + Duration::from_secs(1);
        if until.is_some() {
            state.restored.push(Reverse(release));
        } else {
            state.charged.push(Reverse(release));
        }
        self.frontier.changed.notify_waiters();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::{advance, timeout};

    const PEER_A: PeerKey = [1; 32];
    const PEER_B: PeerKey = [2; 32];
    const PEER_C: PeerKey = [3; 32];
    const OK: Outcome = Outcome::Answered(Duration::from_millis(20));

    #[tokio::test(start_paused = true)]
    async fn a_restored_loan_holds_its_place_until_the_saved_deadline() {
        let pace = FrontierPace::new(1.try_into().unwrap());
        let mut loan = pace.start(false).await;
        loan.lent(Instant::now() + Duration::from_secs(20));
        let (next, interval, releases) = pace.snapshot();
        let restored = FrontierPace::new(1.try_into().unwrap());
        restored.restore(0, next, interval, &releases);
        let before = Instant::now();
        restored.start(false).await.finish(PEER_A, OK);
        assert!((20..=21).contains(&before.elapsed().as_secs()));
    }

    #[tokio::test(start_paused = true)]
    async fn a_lost_loan_holds_its_in_flight_slot_until_deadline_while_finished_frees_immediately()
    {
        let pace = FrontierPace::new(1.try_into().unwrap());
        let mut place = pace.start(false).await;
        let end = Instant::now() + Duration::from_secs(20);
        place.lent(end);
        drop(place);
        let next = pace.start(false).await;
        assert_eq!(Instant::now(), end + Duration::from_secs(1));
        next.finish(PEER_A, OK);

        let before = Instant::now();
        let done = pace.start(false).await;
        assert_eq!(before.elapsed(), Duration::from_secs(1));
        done.finish(PEER_A, OK);
    }

    #[tokio::test(start_paused = true)]
    async fn a_success_cannot_cancel_site_retry_after() {
        let pace = FrontierPace::new(1000.try_into().unwrap());
        let first = pace.start(false).await;
        let second = pace.start(false).await;
        let now = Instant::now();
        first.finish(PEER_A, Outcome::Overloaded(Some(Duration::from_secs(3600))));
        second.finish(PEER_B, OK);
        pace.start(false).await.finish(PEER_A, OK);
        assert_eq!(now.elapsed(), Duration::from_secs(900));
    }

    #[tokio::test(start_paused = true)]
    async fn unused_place_releases_immediately_even_after_lent() {
        let pace = FrontierPace::new(1.try_into().unwrap());
        let start = Instant::now();
        let mut place = pace.start(false).await;
        place.lent(start + Duration::from_secs(85));
        place.unused();
        let next = pace.start(false).await;
        assert_eq!(start.elapsed(), Duration::ZERO);
        next.finish(PEER_A, OK);
    }

    #[tokio::test(start_paused = true)]
    async fn cold_start_probes_cap_at_five_and_ramp_quickly_when_utilised() {
        let pace = FrontierPace::new(1000.try_into().unwrap());
        assert_eq!(pace.rate(), 10.0);
        assert_eq!(pace.in_flight_limit(), 5);

        let mut held = Vec::new();
        for _ in 0..5 {
            held.push(pace.start(false).await);
        }
        assert!(
            timeout(Duration::from_secs(1), pace.start(false))
                .await
                .is_err()
        );
        for p in held {
            p.finish(PEER_A, OK);
        }

        let mut rate = pace.rate();
        for _ in 0..7 {
            let count = (rate.ceil() as usize).max(10);
            for _ in 0..count {
                let p = pace.start(false).await;
                advance(Duration::from_millis(5)).await;
                p.finish(PEER_A, OK);
            }
            advance(Duration::from_millis(200)).await;
            let p = pace.start(false).await;
            p.finish(PEER_A, OK);
            assert!(pace.rate() >= rate);
            rate = pace.rate();
        }
        assert!(pace.rate() > 100.0, "rate did not ramp: {}", pace.rate());
    }

    #[tokio::test(start_paused = true)]
    async fn rate_recovers_from_floor_and_with_neutral_404s_below_five_per_second() {
        let pace = FrontierPace::new(1000.try_into().unwrap());
        while pace.rate() > MIN_RATE {
            pace.start(false)
                .await
                .finish(PEER_A, Outcome::Overloaded(None));
        }
        assert_eq!(pace.rate(), MIN_RATE);

        for _ in 0..40 {
            let p = pace.start(false).await;
            p.finish(PEER_A, OK);
        }
        assert!(
            pace.rate() > 0.5,
            "rate stayed stuck near floor: {}",
            pace.rate()
        );

        let mixed = FrontierPace::new(1000.try_into().unwrap());
        mixed
            .start(false)
            .await
            .finish(PEER_A, Outcome::Overloaded(None));
        mixed
            .start(false)
            .await
            .finish(PEER_A, Outcome::Overloaded(None));
        assert_eq!(mixed.rate(), 2.5);
        for i in 0..25 {
            let p = mixed.start(false).await;
            if i % 5 == 4 {
                p.finish(PEER_A, Outcome::Neutral);
            } else {
                p.finish(PEER_A, OK);
            }
        }
        assert!(
            mixed.rate() > 2.5,
            "rate stayed stuck with neutral 404s: {}",
            mixed.rate()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn timed_out_cold_start_probes_do_not_expand_in_flight_limit() {
        let pace = FrontierPace::new(1000.try_into().unwrap());
        let mut probes = Vec::new();
        for _ in 0..5 {
            probes.push(pace.start(false).await);
        }
        advance(Duration::from_secs(30)).await;
        for (i, p) in probes.into_iter().enumerate() {
            p.finish([i as u8 + 1; 32], Outcome::NetworkError);
        }
        assert!(
            pace.in_flight_limit() <= COLD_START_PROBES,
            "timed-out probes ballooned in_flight_limit to {}",
            pace.in_flight_limit()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn under_utilised_slow_crawler_does_not_inflate_rate() {
        let pace = FrontierPace::new(1000.try_into().unwrap());
        for _ in 0..4 {
            let p = pace.start(false).await;
            advance(Duration::from_millis(200)).await;
            p.finish(PEER_A, OK);
        }
        let p = pace.start(false).await;
        advance(Duration::from_millis(400)).await;
        p.finish(PEER_A, OK);
        assert_eq!(pace.rate(), 10.0);
    }

    #[tokio::test(start_paused = true)]
    async fn browser_renders_open_in_flight_allowance_without_choking_to_rate_over_render_time() {
        let pace = FrontierPace::new(1000.try_into().unwrap());
        let mut probes = Vec::new();
        for _ in 0..5 {
            probes.push(pace.start(true).await);
        }
        advance(Duration::from_secs(7)).await;
        for p in probes {
            p.finish(PEER_A, OK);
        }
        assert!(
            pace.in_flight_limit() >= 70,
            "expected >= 70 in-flight slots for 7s browser renders at 10/s, got {}",
            pace.in_flight_limit()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn single_peer_429_does_not_cut_site_rate_but_two_peers_escalate() {
        let pace = FrontierPace::new(1000.try_into().unwrap());
        let start_rate = pace.rate();
        pace.start(false)
            .await
            .finish(PEER_A, Outcome::RateLimited(Some(Duration::from_secs(30))));
        assert_eq!(pace.rate(), start_rate);
        let before = Instant::now();
        let next = pace.start(false).await;
        assert!(before.elapsed() < Duration::from_secs(1));
        next.finish(PEER_B, Outcome::RateLimited(Some(Duration::from_secs(30))));
        assert_eq!(pace.rate(), start_rate * 0.5);
    }

    #[tokio::test(start_paused = true)]
    async fn single_slow_peer_does_not_throttle_two_peer_site_even_with_new_second_peer() {
        let pace = FrontierPace::new(1000.try_into().unwrap());
        for _ in 0..6 {
            pace.start(false)
                .await
                .finish(PEER_A, Outcome::Answered(Duration::from_millis(50)));
        }
        pace.start(false)
            .await
            .finish(PEER_B, Outcome::Answered(Duration::from_millis(200)));
        let baseline_rate = pace.rate();
        for _ in 0..6 {
            pace.start(false)
                .await
                .finish(PEER_A, Outcome::Answered(Duration::from_millis(500)));
            pace.start(false)
                .await
                .finish(PEER_B, Outcome::Answered(Duration::from_millis(200)));
        }
        assert!(pace.rate() >= baseline_rate);

        for _ in 0..6 {
            pace.start(false)
                .await
                .finish(PEER_A, Outcome::Answered(Duration::from_millis(500)));
            pace.start(false)
                .await
                .finish(PEER_B, Outcome::Answered(Duration::from_millis(700)));
        }
        assert!(pace.rate() < baseline_rate);
    }

    #[tokio::test(start_paused = true)]
    async fn server_error_percentage_uses_consistent_30s_window_at_high_rate() {
        let pace = FrontierPace::new(1000.try_into().unwrap());
        pace.restore(0, 0, 2_500, &[]);
        assert!((pace.rate() - 400.0).abs() < 1.0);
        let now = Instant::now();
        {
            let mut state = pace.state.lock().unwrap();
            for sec in 0..30 {
                let t = now + Duration::from_secs(sec);
                for _ in 0..400 {
                    state.bump_bucket(t, false);
                }
            }
        }
        advance(Duration::from_secs(29)).await;
        let before = pace.rate();
        for _ in 0..223 {
            let p = pace.start(false).await;
            p.finish(PEER_A, Outcome::ServerError);
        }
        assert_eq!(pace.rate(), before);
    }

    #[tokio::test(start_paused = true)]
    async fn isolated_500_far_apart_is_tolerated_while_500_burst_and_503_cut_rate() {
        let pace = FrontierPace::new(1000.try_into().unwrap());
        let before = pace.rate();
        pace.start(false).await.finish(PEER_A, Outcome::ServerError);
        assert_eq!(pace.rate(), before);

        advance(ESCALATION_WINDOW + Duration::from_secs(2)).await;
        pace.start(false).await.finish(PEER_A, Outcome::ServerError);
        assert_eq!(pace.rate(), before);

        pace.start(false).await.finish(PEER_A, Outcome::ServerError);
        assert_eq!(pace.rate(), before * 0.5);

        let after_500 = pace.rate();
        pace.start(false)
            .await
            .finish(PEER_A, Outcome::Overloaded(None));
        assert_eq!(pace.rate(), after_500 * 0.5);
    }

    #[tokio::test(start_paused = true)]
    async fn initial_single_network_error_does_not_cut_site_rate() {
        let pace = FrontierPace::new(1000.try_into().unwrap());
        let before = pace.rate();
        pace.start(false)
            .await
            .finish(PEER_A, Outcome::NetworkError);
        assert_eq!(pace.rate(), before);

        pace.start(false)
            .await
            .finish(PEER_B, Outcome::NetworkError);
        assert_eq!(pace.rate(), before * 0.5);
    }

    #[tokio::test(start_paused = true)]
    async fn concurrent_503_burst_from_same_flight_only_cuts_rate_once() {
        let pace = FrontierPace::new(1000.try_into().unwrap());
        let first = pace.start(false).await;
        let second = pace.start(false).await;
        let third = pace.start(false).await;
        let before = pace.rate();
        first.finish(PEER_A, Outcome::Overloaded(None));
        second.finish(PEER_B, Outcome::Overloaded(None));
        third.finish(PEER_C, Outcome::Overloaded(None));
        assert_eq!(pace.rate(), before * 0.5);
    }

    #[tokio::test(start_paused = true)]
    async fn try_start_rejects_after_pause_extension_and_prevents_bunching() {
        let pace = FrontierPace::new(1000.try_into().unwrap());
        let first = pace.start(false).await;
        let second = pace.start(false).await;
        first.finish(PEER_A, Outcome::Overloaded(None));
        advance(Duration::from_secs(1)).await;
        assert!(pace.try_start(false).is_some());
        assert!(pace.try_start(false).is_none());
        second.finish(PEER_B, Outcome::Overloaded(Some(Duration::from_secs(60))));
        assert!(pace.try_start(false).is_none());
        assert!(
            pace.next_wait()
                .is_some_and(|w| w >= Duration::from_secs(59))
        );
    }

    #[tokio::test(start_paused = true)]
    async fn fresh_takeover_restores_saved_rate_above_initial() {
        let pace = FrontierPace::new(1000.try_into().unwrap());
        pace.restore(0, 0, 10_000, &[]);
        assert!((pace.rate() - 100.0).abs() < 0.01, "{}", pace.rate());
    }

    #[tokio::test(start_paused = true)]
    async fn unused_refusal_does_not_erase_shorter_retry_after() {
        let pace = FrontierPace::new(1000.try_into().unwrap());
        pace.restore(0, 0, 500_000, &[]);
        assert!((pace.rate() - 2.0).abs() < 0.01);
        let older_first = pace.start(false).await;
        let older_second = pace.start(false).await;
        older_first.finish(PEER_A, Outcome::Overloaded(None));
        assert!((pace.rate() - 1.0).abs() < 0.01);
        advance(Duration::from_secs(1)).await;
        let refused = pace.start(false).await;
        older_second.finish(
            PEER_B,
            Outcome::Overloaded(Some(Duration::from_millis(500))),
        );
        refused.unused();
        assert!(pace.try_start(false).is_none());
        let wait = pace.next_wait().unwrap();
        assert!(
            (Duration::from_millis(450)..=Duration::from_millis(550)).contains(&wait),
            "{wait:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn bimodal_http_and_browser_canaries_track_separate_lease_durations() {
        let pace = FrontierPace::new(1000.try_into().unwrap());
        for _ in 0..3 {
            let p = pace.start(true).await;
            advance(Duration::from_secs(7)).await;
            p.finish(PEER_A, OK);
        }
        let browser_limit = pace.in_flight_limit();
        assert!(browser_limit >= 70, "{browser_limit}");

        for _ in 0..20 {
            let p = pace.start(false).await;
            advance(Duration::from_millis(50)).await;
            p.finish(PEER_A, OK);
        }
        let mixed_limit = pace.in_flight_limit();
        assert!(
            mixed_limit < browser_limit,
            "{mixed_limit} < {browser_limit}"
        );
        assert!(mixed_limit >= 5, "{mixed_limit}");
    }
}
