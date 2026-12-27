use std::collections::{BTreeSet, HashMap};
use std::time::{Duration, Instant};

use owc_fetcher::{RenderHint, RenderObservation};
use url::Url;

pub const DEFAULT_TTL: Duration = Duration::from_secs(30 * 24 * 60 * 60);
pub const DEFAULT_PATTERN_MIN_COMPARISONS: u64 = 3;
pub const DEFAULT_PATTERN_MAX_CONTRADICTIONS: u64 = 2;
pub const DEFAULT_CANARY_INTERVAL: u64 = 20;
pub const DEFAULT_MAX_ENTRIES: usize = 2_048;

type KeyHash = [u8; 32];

fn hash_key(key: &str) -> KeyHash {
    *blake3::hash(key.as_bytes()).as_bytes()
}

#[derive(Clone, Debug)]
pub struct MethodEntry {
    pub comparisons: u64,
    pub sufficient: u64,
    pub contradictions: u64,
    pub last_seen: Instant,
    pub typical_bytes: f64,
    pub last_sufficient: bool,
}

impl MethodEntry {
    fn new(now: Instant) -> Self {
        Self {
            comparisons: 0,
            sufficient: 0,
            contradictions: 0,
            last_seen: now,
            typical_bytes: 0.0,
            last_sufficient: false,
        }
    }

    fn update(&mut self, obs: RenderObservation, now: Instant) {
        self.comparisons = self.comparisons.saturating_add(1);
        if obs.http_sufficient {
            self.sufficient = self.sufficient.saturating_add(1);
            self.last_sufficient = true;
            let bytes = obs.http_bytes as f64;
            if self.typical_bytes == 0.0 {
                self.typical_bytes = bytes;
            } else {
                self.typical_bytes = self.typical_bytes * 0.7 + bytes * 0.3;
            }
        } else {
            self.contradictions = self.contradictions.saturating_add(1);
            self.last_sufficient = false;
        }
        self.last_seen = now;
    }

    fn is_fresh(&self, now: Instant, ttl: Duration) -> bool {
        now.saturating_duration_since(self.last_seen) <= ttl
    }
}

#[derive(Clone, Debug)]
pub struct MethodCache {
    exact: HashMap<KeyHash, MethodEntry>,
    pattern: HashMap<KeyHash, MethodEntry>,
    ttl: Duration,
    pattern_min_comparisons: u64,
    pattern_max_contradictions: u64,
    canary_interval: u64,
    max_entries: usize,
    approvals: u64,
    generation: u64,
}

impl Default for MethodCache {
    fn default() -> Self {
        Self::new()
    }
}

impl MethodCache {
    pub fn new() -> Self {
        Self {
            exact: HashMap::new(),
            pattern: HashMap::new(),
            ttl: DEFAULT_TTL,
            pattern_min_comparisons: DEFAULT_PATTERN_MIN_COMPARISONS,
            pattern_max_contradictions: DEFAULT_PATTERN_MAX_CONTRADICTIONS,
            canary_interval: DEFAULT_CANARY_INTERVAL,
            max_entries: DEFAULT_MAX_ENTRIES,
            approvals: 0,
            generation: 0,
        }
    }

    pub fn with_config(
        ttl: Duration,
        pattern_min_comparisons: u64,
        pattern_max_contradictions: u64,
        canary_interval: u64,
        max_entries: usize,
    ) -> Self {
        Self {
            exact: HashMap::new(),
            pattern: HashMap::new(),
            ttl,
            pattern_min_comparisons,
            pattern_max_contradictions,
            canary_interval,
            max_entries: max_entries.max(1),
            approvals: 0,
            generation: 0,
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn len(&self) -> usize {
        self.exact.len() + self.pattern.len()
    }

    pub fn is_empty(&self) -> bool {
        self.exact.is_empty() && self.pattern.is_empty()
    }

    pub fn expects_browser(&self, url: &Url) -> bool {
        self.expects_browser_at(url, Instant::now())
    }

    pub fn expects_browser_at(&self, url: &Url, now: Instant) -> bool {
        let (exact_key, pattern_key) = url_keys(url);
        let exact_hash = hash_key(&exact_key);
        let pattern_hash = hash_key(&pattern_key);

        if let Some(entry) = self.exact.get(&exact_hash)
            && entry.is_fresh(now, self.ttl)
        {
            if entry.contradictions > 0 {
                return true;
            }
            if entry.sufficient > 0 && entry.last_sufficient {
                return false;
            }
        }

        if let Some(entry) = self.pattern.get(&pattern_hash)
            && entry.is_fresh(now, self.ttl)
            && entry.comparisons >= self.pattern_min_comparisons
            && entry.sufficient >= self.pattern_min_comparisons
            && entry.contradictions < self.pattern_max_contradictions
            && entry.last_sufficient
        {
            return false;
        }

        true
    }

    pub fn refresh_hint(&self, url: &Url, previous: RenderHint) -> RenderHint {
        self.refresh_hint_at(url, previous, Instant::now())
    }

    pub fn refresh_hint_at(&self, url: &Url, previous: RenderHint, now: Instant) -> RenderHint {
        let keep_canary = matches!(previous, RenderHint::SkipIfUsual { canary: true, .. });
        let (exact_key, pattern_key) = url_keys(url);
        let exact_hash = hash_key(&exact_key);
        let pattern_hash = hash_key(&pattern_key);

        if let Some(entry) = self.exact.get(&exact_hash)
            && entry.is_fresh(now, self.ttl)
        {
            if entry.contradictions > 0 {
                return RenderHint::MustRender;
            }
            if entry.sufficient > 0 && entry.last_sufficient {
                let typical_bytes = entry.typical_bytes.round().max(0.0) as u64;
                return RenderHint::SkipIfUsual {
                    typical_bytes,
                    canary: keep_canary,
                };
            }
        }

        if let Some(entry) = self.pattern.get(&pattern_hash)
            && entry.is_fresh(now, self.ttl)
            && entry.comparisons >= self.pattern_min_comparisons
            && entry.sufficient >= self.pattern_min_comparisons
            && entry.contradictions < self.pattern_max_contradictions
            && entry.last_sufficient
        {
            let typical_bytes = entry.typical_bytes.round().max(0.0) as u64;
            return RenderHint::SkipIfUsual {
                typical_bytes,
                canary: keep_canary,
            };
        }

        RenderHint::MustRender
    }

    pub fn hint(&mut self, url: &Url) -> RenderHint {
        self.hint_at(url, Instant::now())
    }

    pub fn hint_at(&mut self, url: &Url, now: Instant) -> RenderHint {
        let (exact_key, pattern_key) = url_keys(url);
        let exact_hash = hash_key(&exact_key);
        let pattern_hash = hash_key(&pattern_key);

        if let Some(entry) = self.exact.get(&exact_hash)
            && entry.is_fresh(now, self.ttl)
        {
            if entry.contradictions > 0 {
                return RenderHint::MustRender;
            }
            if entry.sufficient > 0 && entry.last_sufficient {
                let typical_bytes = entry.typical_bytes.round().max(0.0) as u64;
                let canary = self.next_canary();
                return RenderHint::SkipIfUsual {
                    typical_bytes,
                    canary,
                };
            }
        }

        if let Some(entry) = self.pattern.get(&pattern_hash)
            && entry.is_fresh(now, self.ttl)
            && entry.comparisons >= self.pattern_min_comparisons
            && entry.sufficient >= self.pattern_min_comparisons
            && entry.contradictions < self.pattern_max_contradictions
            && entry.last_sufficient
        {
            let typical_bytes = entry.typical_bytes.round().max(0.0) as u64;
            let canary = self.next_canary();
            return RenderHint::SkipIfUsual {
                typical_bytes,
                canary,
            };
        }

        RenderHint::MustRender
    }

    pub fn record(&mut self, url: &Url, obs: RenderObservation) {
        self.record_at(url, obs, Instant::now());
    }

    pub fn record_at(&mut self, url: &Url, obs: RenderObservation, now: Instant) {
        if !obs.rendered {
            return;
        }
        self.generation = self.generation.wrapping_add(1);
        let (exact_key, pattern_key) = url_keys(url);
        let exact_hash = hash_key(&exact_key);
        let pattern_hash = hash_key(&pattern_key);
        let ttl = self.ttl;

        let exact_entry = self
            .exact
            .entry(exact_hash)
            .or_insert_with(|| MethodEntry::new(now));
        if !exact_entry.is_fresh(now, ttl) {
            *exact_entry = MethodEntry::new(now);
        }
        exact_entry.update(obs, now);

        if !obs.exact_only {
            let pattern_entry = self
                .pattern
                .entry(pattern_hash)
                .or_insert_with(|| MethodEntry::new(now));
            if !pattern_entry.is_fresh(now, ttl) {
                *pattern_entry = MethodEntry::new(now);
            }
            pattern_entry.update(obs, now);
        }

        self.evict_if_needed(now);
    }

    fn next_canary(&mut self) -> bool {
        self.approvals = self.approvals.saturating_add(1);
        self.canary_interval > 0 && self.approvals.is_multiple_of(self.canary_interval)
    }

    fn remove_oldest(&mut self, mut entries: Vec<(bool, KeyHash, Instant)>, to_remove: usize) {
        if entries.is_empty() || to_remove == 0 {
            return;
        }
        let count = to_remove.min(entries.len());
        if count < entries.len() {
            entries.select_nth_unstable_by_key(count, |&(_, _, last_seen)| last_seen);
        }
        for &(is_exact, key, _) in entries.iter().take(count) {
            if is_exact {
                self.exact.remove(&key);
            } else {
                self.pattern.remove(&key);
            }
        }
    }

    fn eviction_target(&self) -> usize {
        let total = self.len();
        let excess = total.saturating_sub(self.max_entries);
        let batch = (self.max_entries / 10).min(total.saturating_sub(1));
        excess.max(batch)
    }

    fn evict_if_needed(&mut self, now: Instant) {
        if self.len() <= self.max_entries {
            return;
        }
        let ttl = self.ttl;
        self.exact.retain(|_, entry| entry.is_fresh(now, ttl));
        self.pattern.retain(|_, entry| entry.is_fresh(now, ttl));
        if self.len() <= self.max_entries {
            return;
        }

        let target = self.eviction_target();
        let mut normal: Vec<(bool, KeyHash, Instant)> = Vec::new();
        normal.extend(
            self.exact
                .iter()
                .filter(|(_, entry)| entry.contradictions == 0)
                .map(|(&key, entry)| (true, key, entry.last_seen)),
        );
        normal.extend(
            self.pattern
                .iter()
                .filter(|(_, entry)| entry.contradictions == 0)
                .map(|(&key, entry)| (false, key, entry.last_seen)),
        );
        self.remove_oldest(normal, target);

        if self.len() <= self.max_entries {
            return;
        }

        let target = self.eviction_target();
        let mut contradicted: Vec<(bool, KeyHash, Instant)> = Vec::with_capacity(self.len());
        contradicted.extend(
            self.exact
                .iter()
                .map(|(&key, entry)| (true, key, entry.last_seen)),
        );
        contradicted.extend(
            self.pattern
                .iter()
                .map(|(&key, entry)| (false, key, entry.last_seen)),
        );
        self.remove_oldest(contradicted, target);
    }
}

pub fn url_keys(url: &Url) -> (String, String) {
    let origin = origin_string(url);
    let mut exact = format!("{origin}{}", url.path());
    if let Some(query) = url.query()
        && !query.is_empty()
    {
        exact.push('?');
        exact.push_str(query);
    }

    let segments: Vec<&str> = url
        .path()
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    let count = segments.len();
    let mut pattern_path = String::new();
    if count == 0 {
        pattern_path.push('/');
    } else {
        for (idx, segment) in segments.iter().enumerate() {
            pattern_path.push('/');
            if is_id_segment(segment) {
                pattern_path.push_str("{id}");
            } else if is_slug_segment(segment) || (count >= 2 && idx + 1 == count) {
                pattern_path.push('*');
            } else {
                pattern_path.push_str(segment);
            }
        }
    }

    let mut pattern = format!("{origin}{pattern_path}");
    if let Some(query) = url.query()
        && !query.is_empty()
    {
        let names: BTreeSet<&str> = query
            .split('&')
            .filter_map(|pair| {
                let name = pair.split('=').next().unwrap_or("");
                (!name.is_empty()).then_some(name)
            })
            .collect();
        if !names.is_empty() {
            pattern.push('?');
            for (idx, name) in names.iter().enumerate() {
                if idx > 0 {
                    pattern.push('&');
                }
                pattern.push_str(name);
            }
        }
    }

    (exact, pattern)
}

fn origin_string(url: &Url) -> String {
    let host = url.host_str().unwrap_or("");
    match url.port() {
        Some(port) => format!("{}://{host}:{port}", url.scheme()),
        None => format!("{}://{host}", url.scheme()),
    }
}

fn is_id_segment(segment: &str) -> bool {
    if segment.is_empty() {
        return false;
    }
    if segment.bytes().all(|byte| byte.is_ascii_digit()) {
        return true;
    }
    if segment.len() >= 6 && segment.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return true;
    }
    if segment.len() >= 8
        && segment
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
        && segment.bytes().any(|byte| byte.is_ascii_digit())
    {
        return true;
    }
    let digits = segment.bytes().filter(|byte| byte.is_ascii_digit()).count();
    segment.len() >= 4 && digits * 2 >= segment.len()
}

fn is_slug_segment(segment: &str) -> bool {
    let hyphens = segment.bytes().filter(|&byte| byte == b'-').count();
    let underscores = segment.bytes().filter(|&byte| byte == b'_').count();
    hyphens >= 2 || underscores >= 2 || segment.len() > 24
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(raw: &str) -> Url {
        Url::parse(raw).unwrap()
    }

    fn ok_obs(http_bytes: u64) -> RenderObservation {
        RenderObservation {
            rendered: true,
            http_sufficient: true,
            http_bytes,
            exact_only: false,
        }
    }

    fn fail_obs(http_bytes: u64, exact_only: bool) -> RenderObservation {
        RenderObservation {
            rendered: true,
            http_sufficient: false,
            http_bytes,
            exact_only,
        }
    }

    #[test]
    fn url_keys_generalise_ids_slugs_leaf_segments_and_sorted_query_names() {
        assert_eq!(
            url_keys(&url("https://example.com/articles/my-first-post?z=1&a=2")),
            (
                "https://example.com/articles/my-first-post?z=1&a=2".to_owned(),
                "https://example.com/articles/*?a&z".to_owned()
            )
        );
        assert_eq!(
            url_keys(&url("https://example.com/users/12345/profile")),
            (
                "https://example.com/users/12345/profile".to_owned(),
                "https://example.com/users/{id}/*".to_owned()
            )
        );
        assert_eq!(
            url_keys(&url("https://example.com/items/deadbeef")),
            (
                "https://example.com/items/deadbeef".to_owned(),
                "https://example.com/items/{id}".to_owned()
            )
        );
        assert_eq!(
            url_keys(&url("https://example.com/about")),
            (
                "https://example.com/about".to_owned(),
                "https://example.com/about".to_owned()
            )
        );
        assert_eq!(
            url_keys(&url("https://example.com/")),
            (
                "https://example.com/".to_owned(),
                "https://example.com/".to_owned()
            )
        );
    }

    #[test]
    fn pattern_requires_three_comparisons_and_exact_contradiction_is_sticky() {
        let mut cache = MethodCache::new();
        let u1 = url("https://example.com/posts/alpha");
        let u2 = url("https://example.com/posts/beta");
        let u3 = url("https://example.com/posts/gamma");
        let u4 = url("https://example.com/posts/delta");

        assert_eq!(cache.hint(&u1), RenderHint::MustRender);
        cache.record(&u1, ok_obs(4000));
        cache.record(&u2, ok_obs(4200));
        assert_eq!(cache.hint(&u4), RenderHint::MustRender);
        cache.record(&u3, ok_obs(4100));

        assert!(matches!(
            cache.hint(&u4),
            RenderHint::SkipIfUsual { canary: false, .. }
        ));

        cache.record(&u4, fail_obs(4100, true));
        assert_eq!(cache.hint(&u4), RenderHint::MustRender);
        let u5 = url("https://example.com/posts/epsilon");
        assert!(matches!(
            cache.hint(&u5),
            RenderHint::SkipIfUsual { canary: false, .. }
        ));

        cache.record(&u1, fail_obs(4000, false));
        assert_eq!(cache.hint(&u1), RenderHint::MustRender);
        assert_eq!(cache.hint(&u5), RenderHint::MustRender);

        cache.record(&u5, ok_obs(4100));
        assert_eq!(cache.hint(&u1), RenderHint::MustRender);
        assert!(matches!(
            cache.hint(&url("https://example.com/posts/zeta")),
            RenderHint::SkipIfUsual { .. }
        ));
    }

    #[test]
    fn too_many_pattern_contradictions_disable_pattern_skipping() {
        let mut cache = MethodCache::new();
        cache.record(&url("https://example.com/p/bad-0"), fail_obs(3000, false));
        for idx in 0..3 {
            cache.record(
                &url(&format!("https://example.com/p/ok-{idx}")),
                ok_obs(3000),
            );
        }
        assert!(matches!(
            cache.hint(&url("https://example.com/p/after-one-contradiction")),
            RenderHint::SkipIfUsual { .. }
        ));

        cache.record(&url("https://example.com/p/bad-1"), fail_obs(3000, false));
        cache.record(&url("https://example.com/p/later-ok"), ok_obs(3000));
        assert_eq!(
            cache.hint(&url("https://example.com/p/fresh")),
            RenderHint::MustRender
        );

        let mut two_bad = MethodCache::new();
        for idx in 0..3 {
            two_bad.record(
                &url(&format!("https://example.com/q/ok-{idx}")),
                ok_obs(3000),
            );
        }
        two_bad.record(&url("https://example.com/q/bad-0"), fail_obs(3000, false));
        two_bad.record(&url("https://example.com/q/bad-1"), fail_obs(3000, false));
        assert_eq!(
            two_bad.hint(&url("https://example.com/q/fresh")),
            RenderHint::MustRender
        );
        two_bad.record(&url("https://example.com/q/later-ok"), ok_obs(3000));
        assert_eq!(
            two_bad.hint(&url("https://example.com/q/fresh")),
            RenderHint::MustRender
        );
    }

    #[test]
    fn sticky_exact_contradiction_survives_normal_eviction() {
        let base = Instant::now();
        let mut cache = MethodCache::with_config(Duration::from_secs(600), 3, 2, 20, 6);
        let sticky = url("https://example.com/posts/sticky");
        cache.record_at(&sticky, fail_obs(4000, true), base);

        for i in 1..=20u64 {
            cache.record_at(
                &url(&format!("https://example.com/posts/ok-{i}")),
                ok_obs(4000),
                base + Duration::from_secs(i),
            );
        }

        let check_at = base + Duration::from_secs(21);
        assert!(cache.len() <= 6, "len={}", cache.len());
        assert_eq!(cache.hint_at(&sticky, check_at), RenderHint::MustRender);
        assert!(matches!(
            cache.hint_at(&url("https://example.com/posts/new"), check_at),
            RenderHint::SkipIfUsual { .. }
        ));

        for i in 0..10u64 {
            cache.record_at(
                &url(&format!("https://example.com/only-bad/{i}")),
                fail_obs(4000, true),
                base + Duration::from_secs(30 + i),
            );
        }
        assert!(cache.len() <= 6, "len={}", cache.len());
    }

    #[test]
    fn deterministic_canary_fires_every_twentieth_approval() {
        let mut cache = MethodCache::new();
        let target = url("https://example.com/doc");
        cache.record(&target, ok_obs(5000));
        let mut canaries = Vec::new();
        for step in 1..=40 {
            match cache.hint(&target) {
                RenderHint::SkipIfUsual { canary: true, .. } => canaries.push(step),
                RenderHint::SkipIfUsual { canary: false, .. } => {}
                RenderHint::MustRender => panic!("expected SkipIfUsual at step {step}"),
            }
        }
        assert_eq!(canaries, vec![20, 40]);
    }

    #[test]
    fn refresh_hint_updates_without_consuming_canary_approvals() {
        let mut cache = MethodCache::new();
        let target = url("https://example.com/doc");
        cache.record(&target, ok_obs(5000));
        let mut last = RenderHint::MustRender;
        for _ in 0..19 {
            last = cache.hint(&target);
        }
        assert!(matches!(
            last,
            RenderHint::SkipIfUsual { canary: false, .. }
        ));
        cache.record(&target, ok_obs(9000));
        let refreshed = cache.refresh_hint(&target, last);
        assert!(matches!(
            refreshed,
            RenderHint::SkipIfUsual {
                canary: false,
                typical_bytes,
            } if typical_bytes > 5000
        ));
        let twentieth = cache.hint(&target);
        assert!(matches!(
            twentieth,
            RenderHint::SkipIfUsual { canary: true, .. }
        ));
        assert!(matches!(
            cache.refresh_hint(&target, twentieth),
            RenderHint::SkipIfUsual { canary: true, .. }
        ));
        cache.record(&target, fail_obs(9000, false));
        assert_eq!(
            cache.refresh_hint(&target, twentieth),
            RenderHint::MustRender
        );
    }

    #[test]
    fn ttl_expiry_and_eviction_bound_cache_size() {
        let base = Instant::now();
        let mut cache = MethodCache::with_config(Duration::from_secs(60), 3, 2, 20, 4);
        let u1 = url("https://example.com/a");
        cache.record_at(&u1, ok_obs(1000), base);
        assert!(matches!(
            cache.hint_at(&u1, base + Duration::from_secs(30)),
            RenderHint::SkipIfUsual { .. }
        ));
        assert_eq!(
            cache.hint_at(&u1, base + Duration::from_secs(61)),
            RenderHint::MustRender
        );

        for i in 0..10 {
            cache.record_at(
                &url(&format!("https://example.com/item/{i}")),
                ok_obs(2000),
                base + Duration::from_secs(i),
            );
        }
        assert!(cache.len() <= 4, "len={}", cache.len());

        let mut batched = MethodCache::with_config(Duration::from_secs(60), 3, 2, 20, 20);
        for i in 0..25u64 {
            batched.record_at(
                &url(&format!("https://example.com/batch/{i}")),
                ok_obs(2000),
                base + Duration::from_secs(i),
            );
        }
        assert!(batched.len() <= 20, "len={}", batched.len());
        assert!(matches!(
            batched.hint_at(
                &url("https://example.com/batch/24"),
                base + Duration::from_secs(24)
            ),
            RenderHint::SkipIfUsual { .. }
        ));
    }
}
