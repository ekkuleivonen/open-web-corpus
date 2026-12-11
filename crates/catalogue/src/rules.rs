use std::collections::{BTreeSet, VecDeque};

use crate::types::{Ask, MemberId, Pace, Posting, Settings, Time};

pub struct SiteNow {
    pub waiting: u64,
    pub pending: u64,
    pub free_pace: u64,
    pub members: u64,
}

fn pages_at(pace: u64, settings: &Settings) -> u64 {
    pace.saturating_mul(settings.lease_length) / 1_000_000
}

fn peers_with_room(free_pace: u64, settings: &Settings) -> u64 {
    free_pace.div_ceil(settings.peer_pace.thousandths().max(1))
}

pub fn room(site: &SiteNow, settings: &Settings) -> u64 {
    let by_pages = site.waiting.div_ceil(settings.lease_pages.max(1));
    peers_with_room(site.free_pace, settings).min(by_pages)
}

pub fn posting(name: &str, site: &SiteNow, settings: &Settings, waited: Time) -> Option<Posting> {
    let room = room(site, settings);
    (room > 0).then(|| Posting {
        site: name.to_owned(),
        members: site.members,
        room,
        left: site.pending,
        waited,
    })
}

pub struct Picker<'a> {
    pub own_sites: &'a BTreeSet<String>,
    pub working: &'a BTreeSet<String>,
    pub minimum: u64,
}

pub fn pick<'a>(postings: &'a [Posting], picker: &Picker<'_>) -> Option<&'a Posting> {
    let fewest_left = |posting: &&Posting| (posting.left, std::cmp::Reverse(posting.waited));
    let free = |posting: &&Posting| !picker.working.contains(&posting.site);
    let own = postings
        .iter()
        .filter(free)
        .filter(|posting| picker.own_sites.contains(&posting.site))
        .min_by_key(fewest_left);
    own.or_else(|| {
        postings
            .iter()
            .filter(free)
            .filter(|posting| posting.members >= picker.minimum)
            .min_by_key(fewest_left)
    })
}

pub struct Comer {
    pub ask: Ask,
    pub came_at: Time,
}

pub fn choose(comers: &VecDeque<Comer>) -> Option<usize> {
    (!comers.is_empty()).then_some(0)
}

pub fn may_fetch(ask: &Ask, members: &BTreeSet<MemberId>) -> bool {
    members.len() as u64 >= ask.minimum || members.contains(&*ask.member)
}

pub struct Terms {
    pub pace: Pace,
    pub pages: u64,
    pub lasts: Time,
}

pub fn lease_terms(
    free_pace: u64,
    asked: Pace,
    waiting: u64,
    comers: u64,
    settings: &Settings,
) -> Option<Terms> {
    let room = free_pace.min(settings.peer_pace.thousandths());
    let pace = room.min(asked.thousandths());
    let share = waiting.div_ceil(comers.max(peers_with_room(free_pace, settings)).max(1));
    let pages = pages_at(room, settings)
        .max(1)
        .min(settings.lease_pages)
        .min(share);
    if pages == 0 || pace == 0 {
        return None;
    }
    Some(Terms {
        pace: Pace(pace),
        pages: pages.min(pages_at(pace, settings).max(1)),
        lasts: settings.lease_length.saturating_add(Pace(pace).gap()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn posting(site: &str, members: u64, left: u64, waited: Time) -> Posting {
        Posting {
            site: site.to_owned(),
            members,
            room: 1,
            left,
            waited,
        }
    }

    fn set(sites: &[&str]) -> BTreeSet<String> {
        sites.iter().map(|site| site.to_string()).collect()
    }

    #[test]
    fn a_peer_takes_its_own_member_first_then_the_fewest_pages_left_it_may_work() {
        let postings = [
            posting("big.test", 3, 900, 10),
            posting("mine.test", 0, 500, 0),
            posting("mine-busy.test", 0, 1, 0),
            posting("small.test", 3, 3, 0),
            posting("busy.test", 3, 1, 0),
            posting("few.test", 1, 2, 0),
            posting("older.test", 3, 3, 50),
        ];
        let (own, working) = (
            set(&["mine.test", "mine-busy.test"]),
            set(&["busy.test", "mine-busy.test"]),
        );
        let picker = Picker {
            own_sites: &own,
            working: &working,
            minimum: 2,
        };
        assert_eq!(pick(&postings, &picker).unwrap().site, "mine.test");
        let none = set(&[]);
        let stranger = Picker {
            own_sites: &none,
            ..picker
        };
        assert_eq!(pick(&postings, &stranger).unwrap().site, "older.test");
        let open = Picker {
            minimum: 0,
            ..stranger
        };
        assert_eq!(pick(&postings, &open).unwrap().site, "few.test");
    }

    #[test]
    fn a_posting_has_room_exactly_when_a_lease_could_be_given() {
        let slow_peers = Settings {
            peer_pace: Pace(10),
            ..Settings::default()
        };
        for settings in [Settings::default(), slow_peers] {
            for free in [0, 10, 16, 17, 500, 999, 1_000, 1_001, 1_500, 4_990, 5_000] {
                for waiting in [0, 1, 25] {
                    let site = SiteNow {
                        waiting,
                        pending: waiting,
                        free_pace: free,
                        members: 1,
                    };
                    let lease = lease_terms(free, Pace::per_second(9), waiting, 1, &settings);
                    assert_eq!(
                        room(&site, &settings) > 0,
                        lease.is_some(),
                        "{free} {waiting}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_lease_fits_the_free_pace_and_shares_the_waiting_pages_among_the_peers_there_is_room_for() {
        let settings = Settings::default();
        let terms = |free, waiting, comers| {
            lease_terms(free, Pace::per_second(9), waiting, comers, &settings)
                .map(|terms| (terms.pace.thousandths(), terms.pages))
        };

        assert_eq!(terms(5_000, 100, 1), Some((1_000, 20)));
        assert_eq!(terms(250, 100, 1), Some((250, 15)));
        assert_eq!(terms(10, 100, 1), Some((10, 1)));
        for (free, pages, lasts) in [
            (5_000, 20, 61_000),
            (17, 1, 60_000 + 58_824),
            (16, 1, 60_000 + 62_500),
            (10, 1, 160_000),
            (1, 1, 1_060_000),
        ] {
            let terms = lease_terms(free, Pace::per_second(9), 100, 1, &settings).unwrap();
            assert_eq!((terms.pages, terms.lasts), (pages, lasts), "{free}");
        }
        assert_eq!(terms(0, 100, 1), None);
        assert_eq!(terms(5_000, 6, 4), Some((1_000, 2)));
        assert_eq!(
            terms(5_000, 20, 1),
            Some((1_000, 4)),
            "one peer that came alone takes a share of the room, not every page"
        );
    }
}
