use std::collections::{BTreeSet, VecDeque};

use minicbor::{Decode, Encode};

use crate::types::{Ask, MemberId, Pace, Settings, Time};

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct Posting {
    #[n(0)]
    pub site: String,
    #[n(1)]
    pub room: u64,
    #[n(2)]
    pub left: u64,
    #[n(3)]
    pub waited: Time,
}

pub struct SiteNow {
    pub waiting: u64,
    pub pending: u64,
    pub free_pace: u64,
}

pub fn room(site: &SiteNow, settings: &Settings) -> u64 {
    let by_pace = site.free_pace / settings.peer_pace.thousandths().max(1);
    let by_pages = site.waiting.div_ceil(settings.lease_pages.max(1));
    by_pace.min(by_pages)
}

pub fn posting(name: &str, site: &SiteNow, settings: &Settings, waited: Time) -> Option<Posting> {
    let room = room(site, settings);
    (room > 0).then(|| Posting {
        site: name.to_owned(),
        room,
        left: site.pending,
        waited,
    })
}

pub struct Picker<'a> {
    pub own_sites: &'a BTreeSet<String>,
    pub working: &'a BTreeSet<String>,
    pub refused: &'a BTreeSet<String>,
}

pub fn pick<'a>(postings: &'a [Posting], picker: &Picker<'_>) -> Option<&'a Posting> {
    let fewest_left = |posting: &&Posting| (posting.left, std::cmp::Reverse(posting.waited));
    let own = postings
        .iter()
        .filter(|posting| picker.own_sites.contains(&posting.site))
        .min_by_key(fewest_left);
    own.or_else(|| {
        postings
            .iter()
            .filter(|posting| {
                !picker.working.contains(&posting.site) && !picker.refused.contains(&posting.site)
            })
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
    ask.minimum == 0 || members.len() as u64 >= ask.minimum || members.contains(&*ask.member)
}

pub struct Terms {
    pub pace: Pace,
    pub pages: u64,
}

pub fn lease_terms(
    free_pace: u64,
    asked: Pace,
    waiting: u64,
    comers: u64,
    settings: &Settings,
) -> Option<Terms> {
    let pace = free_pace
        .min(asked.thousandths())
        .min(settings.peer_pace.thousandths());
    let fit = pace * settings.lease_length / 1_000_000;
    let share = waiting.div_ceil(comers.max(1));
    let pages = fit.min(settings.lease_pages).min(share);
    (pages > 0).then_some(Terms {
        pace: Pace(pace),
        pages,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn posting(site: &str, left: u64, waited: Time) -> Posting {
        Posting {
            site: site.to_owned(),
            room: 1,
            left,
            waited,
        }
    }

    #[test]
    fn a_peer_takes_its_own_member_first_then_the_fewest_pages_left_it_can_work() {
        let postings = [
            posting("big.test", 900, 10),
            posting("mine.test", 500, 0),
            posting("small.test", 3, 0),
            posting("busy.test", 1, 0),
            posting("refused.test", 2, 0),
            posting("older.test", 3, 50),
        ];
        let set = |sites: &[&str]| {
            sites
                .iter()
                .map(|site| site.to_string())
                .collect::<BTreeSet<_>>()
        };
        let (own, working, refused) = (
            set(&["mine.test"]),
            set(&["busy.test"]),
            set(&["refused.test"]),
        );
        let picker = Picker {
            own_sites: &own,
            working: &working,
            refused: &refused,
        };
        assert_eq!(pick(&postings, &picker).unwrap().site, "mine.test");
        let none = set(&[]);
        let stranger = Picker {
            own_sites: &none,
            ..picker
        };
        assert_eq!(pick(&postings, &stranger).unwrap().site, "older.test");
    }

    #[test]
    fn a_lease_fits_the_free_pace_and_shares_the_waiting_pages_among_the_peers_that_came() {
        let settings = Settings::default();
        let terms = |free, waiting, comers| {
            lease_terms(free, Pace::per_second(9), waiting, comers, &settings)
                .map(|terms| (terms.pace.thousandths(), terms.pages))
        };
        assert_eq!(terms(5_000, 100, 1), Some((1_000, 20)));
        assert_eq!(terms(250, 100, 1), Some((250, 15)));
        assert_eq!(terms(10, 100, 1), None);
        assert_eq!(terms(5_000, 6, 4), Some((1_000, 2)));
    }
}
