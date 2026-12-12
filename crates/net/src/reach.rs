use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::net::{IpAddr, SocketAddr};

use libp2p::swarm::ConnectionId;
use libp2p::{Multiaddr, PeerId};
use tokio::time::Instant;

pub(crate) const REACH_UNKNOWN: u32 = 0;
pub(crate) const REACH_OPEN: u32 = 1;
pub(crate) const REACH_CLOSED: u32 = 2;
pub(crate) const REACH_EASY: u32 = 3;
pub(crate) const REACH_HARD: u32 = 4;

const MAX_LISTENER_CANDIDATES: usize = 4;
const MAX_IGD_CANDIDATES: usize = 2;
const MAX_OBSERVED_CANDIDATES: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum IpFamily {
    V4,
    V6,
}

impl IpFamily {
    pub fn of(ip: IpAddr) -> IpFamily {
        match ip {
            IpAddr::V4(_) => IpFamily::V4,
            IpAddr::V6(_) => IpFamily::V6,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    Unknown,
    Open,
    Closed,
    Easy,
    Hard,
}

impl Reach {
    pub fn as_str(self) -> &'static str {
        match self {
            Reach::Unknown => "unknown",
            Reach::Open => "open",
            Reach::Closed => "closed",
            Reach::Easy => "easy",
            Reach::Hard => "hard",
        }
    }

    pub fn is_not_open(self) -> bool {
        matches!(self, Reach::Closed | Reach::Easy | Reach::Hard)
    }

    pub(crate) fn to_wire(self) -> u32 {
        match self {
            Reach::Unknown => REACH_UNKNOWN,
            Reach::Open => REACH_OPEN,
            Reach::Closed => REACH_CLOSED,
            Reach::Easy => REACH_EASY,
            Reach::Hard => REACH_HARD,
        }
    }

    pub(crate) fn from_wire_conservative(code: Option<u32>) -> Reach {
        match code {
            Some(REACH_OPEN) => Reach::Open,
            Some(REACH_EASY) => Reach::Easy,
            Some(REACH_HARD) => Reach::Hard,
            _ => Reach::Closed,
        }
    }

    pub(crate) fn from_lookup_wire(code: Option<u32>, has_holders: bool) -> Reach {
        match code {
            Some(REACH_OPEN) => Reach::Open,
            Some(REACH_EASY) => Reach::Easy,
            Some(REACH_HARD) => Reach::Hard,
            Some(REACH_CLOSED) => Reach::Closed,
            Some(REACH_UNKNOWN) if !has_holders => Reach::Unknown,
            None if !has_holders => Reach::Unknown,
            _ => Reach::Closed,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FamilyReachStatus {
    pub v4: Reach,
    pub v6: Reach,
}

impl FamilyReachStatus {
    pub(crate) fn overall(&self) -> Reach {
        if self.v4 == Reach::Open || self.v6 == Reach::Open {
            Reach::Open
        } else if self.v4 == Reach::Easy || self.v6 == Reach::Easy {
            Reach::Easy
        } else if self.v4 == Reach::Hard || self.v6 == Reach::Hard {
            Reach::Hard
        } else if self.v4 == Reach::Closed || self.v6 == Reach::Closed {
            Reach::Closed
        } else {
            Reach::Unknown
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ObserverReport {
    pub(crate) peer_id: PeerId,
    pub(crate) observer_ip: IpAddr,
    pub(crate) observed: SocketAddr,
    pub(crate) family: IpFamily,
    pub(crate) connected_at: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ObservationGeneration {
    pub(crate) since: Instant,
    pub(crate) previous_since: Instant,
    pub(crate) outside_ip: Option<IpAddr>,
}

impl ObservationGeneration {
    pub(crate) fn new(now: Instant) -> ObservationGeneration {
        ObservationGeneration {
            since: now,
            previous_since: now,
            outside_ip: None,
        }
    }

    pub(crate) fn counts(&self, connected_at: Instant, observed_ip: IpAddr) -> bool {
        connected_at >= self.since
            || (connected_at >= self.previous_since && self.outside_ip == Some(observed_ip))
    }

    pub(crate) fn observe(
        &mut self,
        previous_ip: Option<IpAddr>,
        connected_at: Instant,
        observed_ip: IpAddr,
    ) -> bool {
        let changed = previous_ip.is_some_and(|previous| previous != observed_ip);
        if !changed || connected_at < self.since || self.outside_ip == Some(observed_ip) {
            return false;
        }
        *self = ObservationGeneration {
            since: connected_at,
            previous_since: self.since,
            outside_ip: Some(observed_ip),
        };
        true
    }
}

pub(crate) fn classify_family_nat(
    reports: &BTreeMap<ConnectionId, ObserverReport>,
    family: IpFamily,
    generation: &ObservationGeneration,
    listener_count: usize,
) -> Option<Reach> {
    if listener_count != 1 {
        return None;
    }
    let mut by_peer: BTreeMap<PeerId, (IpAddr, BTreeSet<SocketAddr>)> = BTreeMap::new();
    for report in reports.values() {
        if report.family != family || !generation.counts(report.connected_at, report.observed.ip())
        {
            continue;
        }
        by_peer
            .entry(report.peer_id)
            .and_modify(|(_, observed)| {
                observed.insert(report.observed);
            })
            .or_insert_with(|| {
                let mut set = BTreeSet::new();
                set.insert(report.observed);
                (report.observer_ip, set)
            });
    }
    let mut by_ip: BTreeMap<IpAddr, BTreeSet<SocketAddr>> = BTreeMap::new();
    for (observer_ip, observed) in by_peer.into_values() {
        by_ip.entry(observer_ip).or_default().extend(observed);
    }
    if by_ip.len() < 2 {
        return None;
    }
    let mut all_observed: BTreeSet<SocketAddr> = BTreeSet::new();
    for addrs in by_ip.values() {
        all_observed.extend(addrs.iter().copied());
    }
    if all_observed.len() == 1 {
        Some(Reach::Easy)
    } else {
        Some(Reach::Hard)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum CandidateSource {
    Observed = 0,
    Igd = 1,
    Listener = 2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CandidateStatus {
    Untested,
    Verified,
    Failed,
}

#[derive(Clone, Debug)]
pub(crate) struct CandidateEntry {
    pub(crate) addr: Multiaddr,
    pub(crate) family: IpFamily,
    pub(crate) source: CandidateSource,
    pub(crate) status: CandidateStatus,
    pub(crate) generation: u64,
    pub(crate) consecutive_failures: u32,
    pub(crate) next_probe_at: Instant,
    pub(crate) last_verifier: Option<PeerId>,
    pub(crate) last_touched: Instant,
}

pub(crate) struct CandidateTable {
    entries: BTreeMap<Multiaddr, CandidateEntry>,
    next_generation: u64,
}

impl CandidateTable {
    pub(crate) fn new() -> CandidateTable {
        CandidateTable {
            entries: BTreeMap::new(),
            next_generation: 1,
        }
    }

    pub(crate) fn alloc_generation(&mut self) -> u64 {
        let generation = self.next_generation;
        self.next_generation = self.next_generation.wrapping_add(1).max(1);
        generation
    }

    fn count_by_source(&self, source: CandidateSource) -> usize {
        self.entries
            .values()
            .filter(|entry| entry.source == source)
            .count()
    }

    pub(crate) fn upsert(
        &mut self,
        addr: Multiaddr,
        ip: IpAddr,
        source: CandidateSource,
        now: Instant,
    ) -> bool {
        if let Some(existing) = self.entries.get_mut(&addr) {
            existing.last_touched = now;
            if source > existing.source {
                existing.source = source;
                if existing.status == CandidateStatus::Failed {
                    existing.status = CandidateStatus::Untested;
                    existing.consecutive_failures = 0;
                    existing.next_probe_at = now;
                }
            }
            return false;
        }

        let cap = match source {
            CandidateSource::Listener => MAX_LISTENER_CANDIDATES,
            CandidateSource::Igd => MAX_IGD_CANDIDATES,
            CandidateSource::Observed => MAX_OBSERVED_CANDIDATES,
        };
        if self.count_by_source(source) >= cap {
            if source == CandidateSource::Observed {
                if let Some(evict) = self
                    .entries
                    .values()
                    .filter(|entry| {
                        entry.source == CandidateSource::Observed
                            && entry.status != CandidateStatus::Verified
                    })
                    .min_by_key(|entry| entry.last_touched)
                    .map(|entry| entry.addr.clone())
                {
                    self.entries.remove(&evict);
                } else {
                    return false;
                }
            } else {
                return false;
            }
        }

        let generation = self.alloc_generation();
        self.entries.insert(
            addr.clone(),
            CandidateEntry {
                addr,
                family: IpFamily::of(ip),
                source,
                status: CandidateStatus::Untested,
                generation,
                consecutive_failures: 0,
                next_probe_at: now,
                last_verifier: None,
                last_touched: now,
            },
        );
        true
    }

    pub(crate) fn offer(&mut self, addr: Multiaddr, ip: IpAddr, now: Instant) -> bool {
        if self.count_by_source(CandidateSource::Observed) >= MAX_OBSERVED_CANDIDATES {
            return false;
        }
        self.upsert(addr, ip, CandidateSource::Observed, now)
    }

    pub(crate) fn get(&self, addr: &Multiaddr) -> Option<&CandidateEntry> {
        self.entries.get(addr)
    }

    pub(crate) fn get_mut(&mut self, addr: &Multiaddr) -> Option<&mut CandidateEntry> {
        self.entries.get_mut(addr)
    }

    pub(crate) fn remove(&mut self, addr: &Multiaddr) -> Option<CandidateEntry> {
        self.entries.remove(addr)
    }

    pub(crate) fn remove_by_source_and_family(
        &mut self,
        source: CandidateSource,
        family: IpFamily,
    ) -> Vec<CandidateEntry> {
        let doomed: Vec<Multiaddr> = self
            .entries
            .values()
            .filter(|entry| entry.source == source && entry.family == family)
            .map(|entry| entry.addr.clone())
            .collect();
        let mut removed = Vec::with_capacity(doomed.len());
        for addr in doomed {
            if let Some(entry) = self.entries.remove(&addr) {
                removed.push(entry);
            }
        }
        removed
    }

    pub(crate) fn schedule_immediate_recheck(&mut self, family: IpFamily, now: Instant) {
        let addrs: Vec<Multiaddr> = self
            .entries
            .values()
            .filter(|entry| entry.family == family)
            .map(|entry| entry.addr.clone())
            .collect();
        for addr in addrs {
            let generation = self.alloc_generation();
            if let Some(entry) = self.entries.get_mut(&addr) {
                entry.generation = generation;
                entry.next_probe_at = now;
            }
        }
    }

    pub(crate) fn verified_addrs(&self) -> Vec<Multiaddr> {
        self.entries
            .values()
            .filter(|entry| entry.status == CandidateStatus::Verified)
            .map(|entry| entry.addr.clone())
            .collect()
    }

    pub(crate) fn has_verified_for_family(&self, family: IpFamily) -> bool {
        self.entries
            .values()
            .any(|entry| entry.family == family && entry.status == CandidateStatus::Verified)
    }

    pub(crate) fn has_failed_for_family(&self, family: IpFamily) -> bool {
        self.entries
            .values()
            .any(|entry| entry.family == family && entry.status == CandidateStatus::Failed)
    }

    pub(crate) fn has_untested_non_observed_for_family(&self, family: IpFamily) -> bool {
        self.entries.values().any(|entry| {
            entry.family == family
                && entry.source != CandidateSource::Observed
                && entry.status == CandidateStatus::Untested
        })
    }

    pub(crate) fn due_candidates(
        &self,
        now: Instant,
        in_flight: &HashSet<Multiaddr>,
    ) -> Vec<CandidateEntry> {
        let mut due: Vec<CandidateEntry> = self
            .entries
            .values()
            .filter(|entry| now >= entry.next_probe_at && !in_flight.contains(&entry.addr))
            .cloned()
            .collect();
        due.sort_by_key(|entry| {
            let status_rank = match entry.status {
                CandidateStatus::Untested => 0u8,
                CandidateStatus::Verified => 1u8,
                CandidateStatus::Failed => 2u8,
            };
            (status_rank, entry.next_probe_at, entry.addr.clone())
        });
        due
    }
}
