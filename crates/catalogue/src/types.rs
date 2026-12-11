use std::fmt;

use minicbor::bytes::ByteArray;
use minicbor::{Decode, Encode};

use crate::catalogue::Catalogue;

pub type Time = u64;
pub type PeerId = [u8; 32];
pub type MemberId = [u8; 32];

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
}

impl fmt::Display for Pace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{:03}/s", self.0 / 1000, self.0 % 1000)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Encode, Decode)]
pub struct Position {
    #[n(0)]
    pub turn: u64,
    #[n(1)]
    pub number: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Encode, Decode)]
pub struct LeaseId {
    #[n(0)]
    pub turn: u64,
    #[n(1)]
    pub number: u64,
}

impl fmt::Display for LeaseId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.turn, self.number)
    }
}

#[derive(Clone, Debug)]
pub struct Settings {
    pub lease_pages: u64,
    pub lease_length: Time,
    pub peer_pace: Pace,
    pub ceiling: u64,
    pub beat: Time,
    pub silence: Time,
    pub stuck_wait: Time,
    pub missing_wait: Time,
    pub ask_wait: Time,
    pub tail: usize,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            lease_pages: 20,
            lease_length: 60_000,
            peer_pace: Pace::per_second(1),
            ceiling: owc_crawl::CEILING,
            beat: 1_000,
            silence: 5_000,
            stuck_wait: 600_000,
            missing_wait: 3_600_000,
            ask_wait: 30_000,
            tail: 4_096,
        }
    }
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

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub enum Change {
    #[n(0)]
    TurnBegan,
    #[n(1)]
    CrawlStarted {
        #[n(0)]
        request: CrawlRequest,
    },
    #[n(2)]
    RequestJoined {
        #[n(0)]
        crawl: String,
        #[n(1)]
        request: CrawlRequest,
    },
    #[n(3)]
    LeaseHanded {
        #[n(0)]
        crawl: String,
        #[n(1)]
        peer: ByteArray<32>,
        #[n(2)]
        items: Vec<u32>,
        #[n(3)]
        pace: Pace,
        #[n(4)]
        due_at: Time,
    },
    #[n(4)]
    LeaseReturned {
        #[n(0)]
        lease: LeaseId,
        #[n(1)]
        outcomes: Vec<Outcome>,
    },
    #[n(5)]
    LeaseRanOut {
        #[n(0)]
        lease: LeaseId,
    },
    #[n(6)]
    LeaseRefusedLate {
        #[n(0)]
        lease: LeaseId,
    },
    #[n(7)]
    Replaced {
        #[n(0)]
        gone: ByteArray<32>,
        #[n(1)]
        newcomer: ByteArray<32>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct Entry {
    #[n(0)]
    pub turn: u64,
    #[n(1)]
    pub number: u64,
    #[n(2)]
    pub at: Time,
    #[n(3)]
    pub change: Change,
}

impl Entry {
    pub fn position(&self) -> Position {
        Position {
            turn: self.turn,
            number: self.number,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub struct Copy {
    #[n(0)]
    pub last: Position,
    #[n(1)]
    pub catalogue: Catalogue,
}

#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub enum Catchup {
    #[n(0)]
    Entries {
        #[n(0)]
        prev: Position,
        #[n(1)]
        entries: Vec<Entry>,
    },
    #[n(1)]
    Whole(#[n(0)] Box<Copy>),
}

#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub enum Talk {
    #[n(0)]
    Append {
        #[n(0)]
        turn: u64,
        #[n(1)]
        prev: Position,
        #[n(2)]
        entries: Vec<Entry>,
    },
    #[n(1)]
    Whole {
        #[n(0)]
        turn: u64,
        #[n(1)]
        copy: Box<Copy>,
    },
    #[n(2)]
    Confirm {
        #[n(0)]
        turn: u64,
        #[n(1)]
        number: u64,
    },
    #[n(3)]
    Behind {
        #[n(0)]
        turn: u64,
        #[n(1)]
        last: Position,
    },
    #[n(4)]
    Takeover {
        #[n(0)]
        turn: u64,
        #[n(1)]
        last: Position,
    },
    #[n(5)]
    Grant {
        #[n(0)]
        turn: u64,
        #[n(1)]
        last: Position,
        #[n(2)]
        catchup: Option<Catchup>,
    },
    #[n(6)]
    Refuse {
        #[n(0)]
        turn: u64,
    },
    #[n(7)]
    Beat {
        #[n(0)]
        turn: u64,
        #[n(1)]
        missing: Vec<ByteArray<32>>,
    },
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
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct GiveBack {
    #[n(0)]
    pub crawl: String,
    #[n(1)]
    pub lease: LeaseId,
    #[n(2)]
    pub outcomes: Vec<Outcome>,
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
    pub fetches: Vec<Fetch>,
    #[n(4)]
    pub pace: Pace,
    #[n(5)]
    pub due_at: Time,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
pub struct Work {
    #[n(0)]
    pub crawl_request: Option<String>,
    #[n(1)]
    pub crawl: Option<String>,
    #[n(2)]
    pub lease: Option<LeaseId>,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub enum Why {
    #[n(0)]
    NotActive {
        #[n(0)]
        active: Option<ByteArray<32>>,
    },
    #[n(1)]
    HoldsLease,
    #[n(2)]
    SiteMinimum,
    #[n(3)]
    NoWork,
    #[n(4)]
    BadPattern(#[n(0)] String),
    #[n(5)]
    OtherSite,
    #[n(6)]
    UnknownLease,
    #[n(7)]
    NotYours,
    #[n(8)]
    BadReturn,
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
}

#[derive(Clone, Debug, PartialEq)]
pub enum Out {
    Talk { to: PeerId, talk: Talk },
    Answer { to: PeerId, answer: Answer },
}
