use std::collections::BTreeMap;

use crate::{PLACES, Sketch, add_segment, next_total_step, one_copy};

#[derive(Clone, Debug, Default)]
pub struct Held {
    pub now: BTreeMap<String, u64>,
    pub let_go: BTreeMap<String, (u64, u64)>,
}

impl Held {
    pub fn update(&mut self, now: BTreeMap<String, u64>, at: u64, forget_after: Option<u64>) {
        for (key, bytes) in std::mem::replace(&mut self.now, now) {
            self.let_go.insert(key, (bytes, at));
        }
        self.let_go.retain(|key, (_, left)| {
            if forget_after.is_some() {
                *left = at.min(*left);
            }
            !self.now.contains_key(key) && forget_after.is_none_or(|age| at - *left < age)
        });
    }

    pub fn sketch(&self) -> Sketch {
        let mut sketch = [0; PLACES];
        for (key, bytes) in &self.now {
            add_segment(&mut sketch, key, *bytes);
        }
        for (key, (bytes, _)) in &self.let_go {
            add_segment(&mut sketch, key, *bytes);
        }
        sketch
    }
}

pub struct Posted {
    pub at: u64,
    pub total: Option<u16>,
}

pub fn renews(own: Option<Posted>, matched: bool, at: u64, offset: u64, period: u64) -> bool {
    own.is_none_or(|own| {
        let slot = own.at + period - (own.at + period - offset % period) % period;
        at < own.at || at >= slot || matched && own.total.is_none()
    })
}

pub fn vote(
    total: Option<u16>,
    matched: bool,
    reports: impl Iterator<Item = (u64, Option<Sketch>)>,
) -> Option<u16> {
    if matched || total.is_some() {
        Some(next_total_step(total, one_copy(reports)))
    } else {
        total
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn segments(all: &[(&str, u64)]) -> BTreeMap<String, u64> {
        all.iter().map(|(key, b)| (key.to_string(), *b)).collect()
    }

    fn sketch(all: &[(&str, u64)]) -> Sketch {
        let now = segments(all);
        Held {
            now,
            ..Held::default()
        }
        .sketch()
    }

    #[test]
    fn a_segment_let_go_counts_until_a_report_would_leave_the_board() {
        let mut held = Held::default();
        held.update(segments(&[("a", 10), ("b", 20)]), 100, Some(50));
        held.update(segments(&[("b", 25)]), 110, Some(50));
        assert_eq!(held.sketch(), sketch(&[("a", 10), ("b", 25)]));
        held.update(segments(&[("b", 25)]), 159, Some(50));
        assert_eq!(held.sketch(), sketch(&[("a", 10), ("b", 25)]));
        held.update(segments(&[("b", 25)]), 160, Some(50));
        assert_eq!(held.sketch(), sketch(&[("b", 25)]));
    }

    #[test]
    fn a_segment_that_shrinks_or_returns_counts_once_at_its_present_size() {
        let mut held = Held::default();
        held.update(segments(&[("a", 256 << 20)]), 100, Some(50));
        held.update(segments(&[]), 110, Some(50));
        held.update(segments(&[("a", 128 << 20)]), 120, Some(50));
        assert_eq!(held.sketch(), sketch(&[("a", 128 << 20)]));
        assert!(held.let_go.is_empty());
    }

    #[test]
    fn restarts_do_not_restart_the_wait_and_an_unchecked_clock_forgets_nothing() {
        let mut held = Held::default();
        held.update(segments(&[("a", 10)]), 100, Some(50));
        held.update(segments(&[]), 110, Some(50));
        held.update(segments(&[]), 9999, None);
        assert_eq!(held.sketch(), sketch(&[("a", 10)]));
        held.update(segments(&[]), 120, None);
        held.update(segments(&[]), 160, Some(50));
        assert_eq!(held.sketch(), sketch(&[]));
        held.update(segments(&[("b", 10)]), 9999, None);
        held.update(segments(&[]), 9999, None);
        held.update(segments(&[]), 200, Some(50));
        held.update(segments(&[]), 250, Some(50));
        assert_eq!(held.sketch(), sketch(&[]));
    }
}
