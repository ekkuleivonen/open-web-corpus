use std::collections::BTreeMap;

use iroh::EndpointAddr;
use owc_control::reports::Connection;
use serde::{Deserialize, Serialize};

const WEEK: i64 = 7 * 24;
const ENOUGH: usize = 24;

pub(crate) fn of(active: &EndpointAddr) -> Option<Connection> {
    if active.ip_addrs().next().is_some() {
        Some(Connection::Direct)
    } else {
        active
            .relay_urls()
            .next()
            .is_some()
            .then_some(Connection::Relayed)
    }
}

pub(crate) fn level(connection: Connection) -> u8 {
    2 - connection as u8
}

pub(crate) fn over<'a>(neighbours: impl Iterator<Item = &'a Connection>) -> Option<Connection> {
    let (mut direct, mut all) = (0, 0);
    for &connection in neighbours {
        direct += usize::from(connection == Connection::Direct);
        all += 1;
    }
    match direct * 10 {
        _ if all == 0 => None,
        tenths if tenths >= all * 9 => Some(Connection::Direct),
        tenths if tenths <= all => Some(Connection::Relayed),
        _ => Some(Connection::Mixed),
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Week {
    hours: BTreeMap<i64, u8>,
    pub steady: Option<Connection>,
}

impl Week {
    pub(crate) fn note(&mut self, hour: i64, connection: Connection) {
        self.hours.insert(hour, level(connection));
    }

    pub(crate) fn update(&mut self, hour: i64) {
        self.hours.retain(|&noted, _| hour - noted < WEEK);
        if self.hours.len() < ENOUGH {
            self.steady = None;
            return;
        }
        let hours = self.hours.len() as i64;
        let quarters = 4 * self.hours.values().copied().map(i64::from).sum::<i64>();
        let mut steady = level(self.steady.unwrap_or(Connection::Mixed));
        while steady < 2 && quarters >= (4 * i64::from(steady) + 3) * hours {
            steady += 1;
        }
        while steady > 0 && quarters <= (4 * i64::from(steady) - 3) * hours {
            steady -= 1;
        }
        self.steady = Some(Connection::ALL[usize::from(2 - steady)]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Connection::{Direct, Mixed, Relayed};

    #[test]
    fn one_word_sums_up_the_neighbours_when_nine_in_ten_agree() {
        for (direct, relayed, expected) in [
            (0, 0, None),
            (1, 0, Some(Direct)),
            (0, 1, Some(Relayed)),
            (1, 1, Some(Mixed)),
            (9, 1, Some(Direct)),
            (1, 9, Some(Relayed)),
            (89, 11, Some(Mixed)),
            (11, 89, Some(Mixed)),
        ] {
            let mut all = vec![Direct; direct];
            all.extend(vec![Relayed; relayed]);
            assert_eq!(over(all.iter()), expected, "{direct} {relayed}");
        }
    }

    fn days(week: &mut Week, from: i64, count: i64, seen: fn(i64) -> Option<Connection>) -> usize {
        let mut changes = 0;
        for hour in from * 24..(from + count) * 24 {
            if let Some(connection) = seen(hour) {
                week.note(hour, connection);
            }
            if hour % 24 == 23 {
                let before = week.steady;
                week.update(hour);
                changes += usize::from(before.is_some() && week.steady != before);
            }
        }
        changes
    }

    #[test]
    fn a_day_of_known_hours_is_enough_and_less_is_not() {
        for connection in Connection::ALL {
            let mut week = Week::default();
            for hour in 0..23 {
                week.note(hour, connection);
            }
            week.note(22, connection);
            week.update(23);
            assert_eq!(week.steady, None);
            week.note(100, connection);
            week.update(100);
            assert_eq!(week.steady, Some(connection));
        }
    }

    #[test]
    fn a_connection_that_comes_and_goes_changes_the_word_at_most_once() {
        type Seen = fn(i64) -> Option<Connection>;
        let evenings: Seen = |hour| Some(if hour % 24 < 18 { Direct } else { Mixed });
        let office: Seen = |hour| {
            Some(if (9..18).contains(&(hour % 24)) {
                Relayed
            } else {
                Direct
            })
        };
        let swings: Seen = |hour| Some(if hour / 5 % 2 == 0 { Direct } else { Mixed });
        let hourly: Seen = |hour| Some(if hour % 2 == 0 { Direct } else { Relayed });
        let weekends: Seen = |hour| (hour / 24 % 7 < 5).then_some(Direct);
        for (seen, start, end) in [
            (evenings, None, Direct),
            (office, None, Mixed),
            (office, Some(Direct), Mixed),
            (swings, None, Mixed),
            (swings, Some(Direct), Direct),
            (hourly, Some(Relayed), Mixed),
            (weekends, None, Direct),
        ] {
            let mut week = Week {
                steady: start,
                ..Week::default()
            };
            assert!(days(&mut week, 0, 60, seen) <= 1);
            assert_eq!(week.steady, Some(end));
        }
    }

    #[test]
    fn one_bad_day_changes_nothing_and_a_lasting_change_counts_within_a_week() {
        let mut week = Week::default();
        days(&mut week, 0, 7, |_| Some(Direct));
        assert_eq!(days(&mut week, 7, 1, |_| Some(Relayed)), 0);
        assert_eq!(days(&mut week, 8, 7, |_| Some(Direct)), 0);
        assert_eq!(days(&mut week, 15, 7, |_| Some(Relayed)), 2);
        assert_eq!(week.steady, Some(Relayed));
    }
}
