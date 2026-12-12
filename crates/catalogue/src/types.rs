use std::collections::BTreeSet;
use std::fmt;

use minicbor::bytes::{ByteArray, ByteVec};
use minicbor::{Decode, Encode};
use sha2::{Digest, Sha256};

pub type Time = u64;
pub type PeerId = [u8; 32];
pub type MemberId = [u8; 32];

pub const MOST_PACE: u64 = 1_000_000_000;
pub const MOST_TEXT: usize = 8_192;
pub const MOST_LEASE_PAGES: usize = 10_000;
pub const MOST_LINKS: usize = 1_000_000;
pub const MOST_LASTS: Time = 86_400_000;
pub const MOST_AROUND_A_MESSAGE: usize = 256;
pub const LEASES_KEPT: Time = 30 * 86_400_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Encode, Decode)]
pub struct ListName {
    #[n(0)]
    pub restarts: u64,
    #[n(1)]
    pub shift: u64,
}

impl fmt::Display for ListName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.restarts, self.shift)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Encode, Decode)]
pub struct LeaseId {
    #[n(0)]
    pub list: ListName,
    #[n(1)]
    pub number: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct FixedList {
    #[n(0)]
    #[cbor(with = "minicbor::bytes")]
    pub fingerprint: [u8; 32],
    #[n(1)]
    pub name: ListName,
    #[n(2)]
    pub librarians: Vec<PeerId>,
    #[n(3)]
    pub reliable: BTreeSet<PeerId>,
}

impl FixedList {
    pub fn gives(&self, peer: &PeerId) -> bool {
        self.librarians.contains(peer)
    }

    pub fn same_librarians(&self, line: &[PeerId]) -> bool {
        let mine: BTreeSet<&PeerId> = self.librarians.iter().collect();
        let theirs: BTreeSet<&PeerId> = line.iter().collect();
        mine == theirs
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Encode, Decode)]
pub struct CopyOrder {
    #[n(0)]
    pub list: ListName,
    #[n(1)]
    pub term: u64,
    #[n(2)]
    pub index: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub struct CopyKey {
    #[n(0)]
    pub order: CopyOrder,
    #[n(1)]
    pub length: u64,
    #[n(2)]
    pub fingerprint: ByteArray<32>,
}

impl CopyKey {
    pub fn of(order: CopyOrder, bytes: &[u8]) -> CopyKey {
        CopyKey {
            order,
            length: bytes.len() as u64,
            fingerprint: fingerprint_of(bytes).into(),
        }
    }

    pub fn pieces(&self, piece: u64) -> u64 {
        self.length.div_ceil(piece.max(1)).max(1)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct HeldCopy {
    #[n(0)]
    pub key: CopyKey,
    #[n(1)]
    #[cbor(with = "minicbor::bytes")]
    pub bytes: Vec<u8>,
}

pub fn fingerprint_of(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Encode, Decode)]
#[cbor(transparent)]
pub struct Pace(#[n(0)] pub u64);

impl Pace {
    pub fn per_second(requests: u64) -> Pace {
        Pace(requests * 1000)
    }

    pub fn thousandths(self) -> u64 {
        self.0
    }

    pub fn gap(self) -> Time {
        1_000_000_u64.div_ceil(self.0.max(1))
    }

    pub fn is_sound(self) -> bool {
        self.0 > 0 && self.0 <= MOST_PACE
    }
}

impl fmt::Display for Pace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{:03}/s", self.0 / 1000, self.0 % 1000)
    }
}

#[derive(Clone, Debug)]
pub struct Settings {
    pub lease_pages: u64,
    pub lease_length: Time,
    pub lease_slack_per_mille: u64,
    pub stuck_ask_again: Time,
    pub peer_pace: Pace,
    pub site_pace: Pace,
    pub ceiling: u64,
    pub tick: Time,
    pub heartbeat_ticks: usize,
    pub election_ticks: usize,
    pub stuck_wait: Time,
    pub ask_wait: Time,
    pub watch_wait: Time,
    pub compact_after: u64,
    pub most_talk: usize,
    pub most_input: usize,
    pub piece: u64,
    pub most_copy: u64,
    pub copy_ask_again: Time,
    pub old_ones_wait: Time,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            lease_pages: 20,
            lease_length: 60_000,
            lease_slack_per_mille: 50,
            stuck_ask_again: 5_000,
            peer_pace: Pace::per_second(1),
            site_pace: Pace::per_second(5),
            ceiling: owc_crawl::CEILING,
            tick: 100,
            heartbeat_ticks: 10,
            election_ticks: 50,
            stuck_wait: 600_000,
            ask_wait: 30_000,
            watch_wait: 30_000,
            compact_after: 1_000,
            most_talk: 17 << 20,
            most_input: 16 << 20,
            piece: 1 << 20,
            most_copy: 1 << 30,
            copy_ask_again: 2_000,
            old_ones_wait: 300_000,
        }
    }
}

impl Settings {
    pub fn held_for(&self, lasts: Time) -> Time {
        lasts.saturating_add(lasts.saturating_mul(self.lease_slack_per_mille) / 1000)
    }
}

pub fn text_is_sound(text: &str) -> bool {
    text.len() <= MOST_TEXT
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct CrawlRequest {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub pattern: String,
    #[n(2)]
    pub from: Option<String>,
    #[n(3)]
    pub limit: Option<u64>,
    #[n(4)]
    pub member: ByteArray<32>,
    #[n(5)]
    pub requested_at: Time,
}

impl CrawlRequest {
    pub fn is_sound(&self) -> bool {
        !self.id.is_empty()
            && text_is_sound(&self.id)
            && text_is_sound(&self.pattern)
            && self.from.as_deref().is_none_or(text_is_sound)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub enum Outcome {
    #[n(0)]
    Fetched {
        #[n(0)]
        flagged: bool,
        #[n(1)]
        capture: Option<ByteArray<32>>,
        #[n(2)]
        links: Vec<String>,
        #[n(3)]
        jumps: Vec<String>,
    },
    #[n(1)]
    NotFetched,
}

fn outcomes_are_sound(outcomes: &[Outcome]) -> bool {
    let mut links = 0;
    outcomes.len() <= MOST_LEASE_PAGES
        && outcomes.iter().all(|outcome| match outcome {
            Outcome::NotFetched => true,
            Outcome::Fetched {
                links: found,
                jumps,
                ..
            } => {
                links += found.len() + jumps.len();
                links <= MOST_LINKS && found.iter().chain(jumps).all(|link| text_is_sound(link))
            }
        })
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub enum Change {
    #[n(0)]
    CrawlStarted {
        #[n(0)]
        request: CrawlRequest,
    },
    #[n(1)]
    RequestJoined {
        #[n(0)]
        crawl: String,
        #[n(1)]
        request: CrawlRequest,
    },
    #[n(2)]
    LeaseHanded {
        #[n(0)]
        site: String,
        #[n(1)]
        crawl: String,
        #[n(2)]
        peer: ByteArray<32>,
        #[n(3)]
        items: Vec<u32>,
        #[n(4)]
        pace: Pace,
        #[n(5)]
        lasts: Time,
        #[n(6)]
        ask: u64,
    },
    #[n(3)]
    LeaseReturned {
        #[n(0)]
        site: String,
        #[n(1)]
        lease: LeaseId,
        #[n(2)]
        outcomes: Vec<Outcome>,
    },
    #[n(4)]
    LeaseRanOut {
        #[n(0)]
        site: String,
        #[n(1)]
        lease: LeaseId,
    },
    #[n(5)]
    LeaseRefusedLate {
        #[n(0)]
        site: String,
        #[n(1)]
        lease: LeaseId,
    },
    #[n(6)]
    RateSet {
        #[n(0)]
        site: String,
        #[n(1)]
        pace: Pace,
    },
    #[n(7)]
    Started {
        #[n(0)]
        copy: Option<CopyKey>,
    },
}

impl Change {
    pub fn is_sound(&self) -> bool {
        match self {
            Change::CrawlStarted { request } => request.is_sound(),
            Change::RequestJoined { crawl, request } => text_is_sound(crawl) && request.is_sound(),
            Change::LeaseHanded {
                site,
                crawl,
                items,
                pace,
                lasts,
                ..
            } => {
                let unique: BTreeSet<&u32> = items.iter().collect();
                text_is_sound(site)
                    && text_is_sound(crawl)
                    && !items.is_empty()
                    && items.len() <= MOST_LEASE_PAGES
                    && unique.len() == items.len()
                    && pace.is_sound()
                    && *lasts > 0
                    && *lasts <= MOST_LASTS
            }
            Change::LeaseReturned { site, outcomes, .. } => {
                text_is_sound(site) && outcomes_are_sound(outcomes)
            }
            Change::LeaseRanOut { site, .. } | Change::LeaseRefusedLate { site, .. } => {
                text_is_sound(site)
            }
            Change::RateSet { site, pace } => text_is_sound(site) && pace.is_sound(),
            Change::Started { .. } => true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct Entry {
    #[n(0)]
    pub at: Time,
    #[n(1)]
    pub change: Change,
}

impl Entry {
    pub fn decode_sound(bytes: &[u8]) -> Option<Entry> {
        minicbor::decode::<Entry>(bytes)
            .ok()
            .filter(|entry| entry.change.is_sound())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct Ask {
    #[n(0)]
    pub peer: ByteArray<32>,
    #[n(1)]
    pub member: ByteArray<32>,
    #[n(2)]
    pub minimum: u64,
    #[n(3)]
    pub most_pace: Pace,
    #[n(4)]
    pub site: String,
    #[n(5)]
    pub number: u64,
    #[n(6)]
    pub none_from: Option<ByteArray<32>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct GiveBack {
    #[n(0)]
    pub site: String,
    #[n(1)]
    pub crawl: String,
    #[n(2)]
    pub lease: LeaseId,
    #[n(3)]
    pub outcomes: Vec<Outcome>,
    #[n(4)]
    pub none_from: Option<ByteArray<32>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct Watch {
    #[n(0)]
    pub peer: ByteArray<32>,
    #[n(1)]
    pub version: u64,
    #[n(2)]
    pub none_from: Option<ByteArray<32>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub enum Input {
    #[n(0)]
    Ask(#[n(0)] Ask),
    #[n(1)]
    GiveBack(#[n(0)] GiveBack),
    #[n(2)]
    Request(#[n(0)] CrawlRequest),
    #[n(3)]
    Watch(#[n(0)] Watch),
}

impl Input {
    pub fn is_sound(&self) -> bool {
        match self {
            Input::Ask(ask) => text_is_sound(&ask.site) && ask.most_pace.is_sound(),
            Input::GiveBack(back) => {
                text_is_sound(&back.site)
                    && text_is_sound(&back.crawl)
                    && outcomes_are_sound(&back.outcomes)
            }
            Input::Request(request) => request.is_sound(),
            Input::Watch(_) => true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct Fetch {
    #[n(0)]
    pub address: String,
    #[n(1)]
    pub linked: String,
    #[n(2)]
    pub follows: Option<ByteArray<32>>,
    #[n(3)]
    pub keep: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct LeaseGiven {
    #[n(0)]
    pub site: String,
    #[n(1)]
    pub crawl: String,
    #[n(2)]
    pub lease: LeaseId,
    #[n(3)]
    pub ask: u64,
    #[n(4)]
    pub fetches: Vec<Fetch>,
    #[n(5)]
    pub pace: Pace,
    #[n(6)]
    pub lasts: Time,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
pub struct Work {
    #[n(0)]
    pub crawl_request: Option<String>,
    #[n(1)]
    pub crawl: Option<String>,
    #[n(2)]
    pub lease: Option<LeaseId>,
    #[n(3)]
    pub ask: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub enum Why {
    #[n(0)]
    NotActive {
        #[n(0)]
        active: Option<ByteArray<32>>,
    },
    #[n(2)]
    SiteMinimum,
    #[n(3)]
    NoWork,
    #[n(4)]
    BadPattern(#[n(0)] String),
    #[n(5)]
    OtherShelf,
    #[n(6)]
    UnknownLease,
    #[n(7)]
    NotYours,
    #[n(8)]
    BadReturn,
    #[n(9)]
    BadStart,
    #[n(10)]
    BadLimit,
    #[n(11)]
    AskedAgain,
    #[n(12)]
    Stopped,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct Posting {
    #[n(0)]
    pub site: String,
    #[n(1)]
    pub members: u64,
    #[n(2)]
    pub room: u64,
    #[n(3)]
    pub left: u64,
    #[n(4)]
    pub waited: Time,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub enum Answer {
    #[n(0)]
    Lease(#[n(0)] LeaseGiven),
    #[n(1)]
    Accepted {
        #[n(0)]
        crawl: String,
        #[n(1)]
        lease: LeaseId,
    },
    #[n(2)]
    RefusedLate {
        #[n(0)]
        crawl: String,
        #[n(1)]
        lease: LeaseId,
    },
    #[n(3)]
    Receipt {
        #[n(0)]
        crawl_request: String,
        #[n(1)]
        crawl: String,
    },
    #[n(4)]
    Refused {
        #[n(0)]
        work: Work,
        #[n(1)]
        why: Why,
    },
    #[n(5)]
    Board {
        #[n(0)]
        version: u64,
        #[n(1)]
        postings: Vec<Posting>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub enum Mark {
    #[n(0)]
    No,
    #[n(1)]
    AskStuck {
        #[n(0)]
        term: u64,
        #[n(1)]
        last_lease: LeaseId,
    },
    #[n(2)]
    AgreeStuck {
        #[n(0)]
        term: u64,
        #[n(1)]
        last_lease: LeaseId,
    },
    #[n(3)]
    CallStuck {
        #[n(0)]
        last_lease: LeaseId,
    },
    #[n(4)]
    StepBack,
    #[n(5)]
    AskCopy,
    #[n(6)]
    HasCopy {
        #[n(0)]
        copy: Option<CopyKey>,
    },
    #[n(7)]
    WantPiece {
        #[n(0)]
        copy: CopyKey,
        #[n(1)]
        piece: u64,
    },
    #[n(8)]
    Piece {
        #[n(0)]
        copy: CopyKey,
        #[n(1)]
        piece: u64,
    },
    #[n(9)]
    NoPiece {
        #[n(0)]
        copy: CopyKey,
    },
    #[n(10)]
    Whole {
        #[n(0)]
        copy: CopyKey,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct Talk {
    #[n(0)]
    pub from: ByteArray<32>,
    #[n(1)]
    pub to: ByteArray<32>,
    #[n(2)]
    pub mark: Mark,
    #[n(3)]
    pub message: ByteVec,
    #[n(4)]
    pub list: ListName,
    #[n(5)]
    pub copy: Option<CopyOrder>,
    #[n(6)]
    pub first: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Out {
    Talk { to: PeerId, bytes: Vec<u8> },
    Answer { to: PeerId, answer: Answer },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_started_after_an_owners_restart_is_newer_than_any_before_it() {
        let before = CopyOrder {
            list: ListName {
                restarts: 0,
                shift: 9,
            },
            term: 9,
            index: 99,
        };
        let after = CopyOrder {
            list: ListName {
                restarts: 1,
                shift: 0,
            },
            term: 1,
            index: 1,
        };
        assert!(after > before);
    }
}
