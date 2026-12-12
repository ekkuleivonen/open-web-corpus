use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use minicbor::bytes::ByteArray;
use minicbor::{Decode, Encode};

use crate::keys::sha256;
use crate::types::{ListSettings, MembershipError, encode_cbor};

pub const WHOLE: u32 = 1_000_000;
pub const MAX_LIST_PEERS: usize = 6_000;
pub const LIBRARIANS: usize = 3;
pub const MOST_WATCHERS_OF_ONE_MEMBER: usize = 2;
const LIST_LABEL: &[u8] = b"owc:list:v1";
const WATCHER_LABEL: &[u8] = b"owc:watcher:v1";
const LIBRARIAN_LABEL: &[u8] = b"owc:librarian:v1";

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(array)]
pub struct Ranked {
    #[n(0)]
    pub peer: ByteArray<32>,
    #[n(1)]
    pub member: ByteArray<32>,
    #[n(2)]
    pub long: u32,
    #[n(3)]
    pub short: u32,
    #[n(4)]
    pub bandwidth: u64,
    #[n(5)]
    pub open: bool,
}

impl Ranked {
    pub fn score(&self) -> u32 {
        ((u64::from(self.long) + u64::from(self.short)) / 2) as u32
    }

    fn sum(&self) -> u64 {
        u64::from(self.long) + u64::from(self.short)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(array)]
pub struct Seen {
    #[n(0)]
    pub peer: ByteArray<32>,
    #[n(1)]
    pub online: u32,
    #[n(2)]
    pub bandwidth: u64,
    #[n(3)]
    pub open: bool,
}

pub trait Members {
    fn member_of(&self, peer: &[u8; 32]) -> Option<[u8; 32]>;
    fn is_removed(&self, member: &[u8; 32]) -> bool;
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Ranking {
    #[n(0)]
    pub restart: u64,
    #[n(1)]
    pub peers: Vec<Ranked>,
}

pub struct Counted<'a> {
    pub watcher: [u8; 32],
    pub seen: &'a [Seen],
}

impl Counted<'_> {
    fn line(&self, peer: &[u8; 32]) -> Option<&Seen> {
        self.seen
            .binary_search_by(|seen| seen.peer[..].cmp(&peer[..]))
            .ok()
            .map(|at| &self.seen[at])
    }
}

impl Ranking {
    pub fn first(peer: [u8; 32], member: [u8; 32]) -> Ranking {
        Ranking {
            restart: 0,
            peers: vec![Ranked {
                peer: ByteArray::from(peer),
                member: ByteArray::from(member),
                long: 0,
                short: 0,
                bandwidth: 0,
                open: false,
            }],
        }
    }

    pub fn check(&self) -> Result<(), MembershipError> {
        if self.peers.is_empty() || self.peers.len() > MAX_LIST_PEERS {
            return Err(MembershipError::new("a ranking names no peer, or too many"));
        }
        if self
            .peers
            .windows(2)
            .any(|pair| pair[0].peer >= pair[1].peer)
        {
            return Err(MembershipError::new(
                "a ranking must be sorted by peer id with each peer once",
            ));
        }
        if self
            .peers
            .iter()
            .any(|ranked| ranked.long > WHOLE || ranked.short > WHOLE)
        {
            return Err(MembershipError::new(
                "a ranking holds a share above the whole",
            ));
        }
        Ok(())
    }

    pub fn fingerprint(&self) -> [u8; 32] {
        let mut bytes = LIST_LABEL.to_vec();
        bytes.extend_from_slice(&encode_cbor(self));
        sha256(&bytes)
    }

    pub fn get(&self, peer: &[u8; 32]) -> Option<&Ranked> {
        self.peers
            .binary_search_by(|ranked| ranked.peer[..].cmp(&peer[..]))
            .ok()
            .map(|at| &self.peers[at])
    }

    pub fn ordered(&self) -> Vec<&Ranked> {
        let mut ordered: Vec<&Ranked> = self.peers.iter().collect();
        ordered.sort_by(|a, b| b.sum().cmp(&a.sum()).then_with(|| a.peer.cmp(&b.peer)));
        ordered
    }

    pub fn reliable(&self, settings: &ListSettings) -> Vec<&Ranked> {
        let mut ordered = self.ordered();
        ordered.truncate(reliable_count(ordered.len(), settings.reliable_one_in));
        ordered
    }

    pub fn next(
        &self,
        watchers: &[[u8; 32]],
        counted: &[Counted<'_>],
        settings: &ListSettings,
        members: &dyn Members,
    ) -> Ranking {
        let mut peers = Vec::new();
        if let ([alone], [note]) = (watchers, counted)
            && note.watcher == *alone
        {
            let held = self.get(alone);
            let member = members.member_of(alone).or_else(|| {
                held.map(|held| *held.member)
                    .filter(|member| !members.is_removed(member))
            });
            if let Some(member) = member {
                peers.push(Ranked {
                    peer: ByteArray::from(*alone),
                    member: ByteArray::from(member),
                    long: moved(held.map_or(0, |held| held.long), WHOLE, settings, true),
                    short: moved(held.map_or(0, |held| held.short), WHOLE, settings, false),
                    bandwidth: held.map_or(0, |held| held.bandwidth),
                    open: held.is_some_and(|held| held.open),
                });
            }
        }
        let spoken: BTreeSet<[u8; 32]> = counted
            .iter()
            .flat_map(|note| note.seen.iter().map(|seen| *seen.peer))
            .collect();
        for peer in spoken {
            let Some(member) = members.member_of(&peer) else {
                continue;
            };
            let lines: Vec<Option<&Seen>> = counted
                .iter()
                .filter(|note| note.watcher != peer)
                .map(|note| note.line(&peer))
                .collect();
            let online = middle(
                lines
                    .iter()
                    .map(|line| line.map_or(0, |seen| seen.online.min(WHOLE))),
            );
            if online == 0 {
                continue;
            }
            let held = self.get(&peer);
            peers.push(Ranked {
                peer: ByteArray::from(peer),
                member: ByteArray::from(member),
                long: moved(held.map_or(0, |held| held.long), online, settings, true),
                short: moved(held.map_or(0, |held| held.short), online, settings, false),
                bandwidth: middle(
                    lines
                        .iter()
                        .map(|line| line.map_or(0, |seen| seen.bandwidth)),
                ),
                open: 2 * lines
                    .iter()
                    .filter(|line| line.is_some_and(|seen| seen.open))
                    .count()
                    > lines.len(),
            });
        }
        if peers.len() > MAX_LIST_PEERS {
            peers.sort_by(|a, b| b.sum().cmp(&a.sum()).then_with(|| a.peer.cmp(&b.peer)));
            peers.truncate(MAX_LIST_PEERS);
        }
        peers.sort_by_key(|ranked| ranked.peer);
        peers.dedup_by(|a, b| a.peer == b.peer);
        Ranking {
            restart: self.restart,
            peers,
        }
    }
}

pub fn restart_ranking(restart: u64, own: Ranked, mut others: Vec<Ranked>) -> Ranking {
    others.retain(|ranked| ranked.peer != own.peer);
    others.sort_by(|a, b| b.sum().cmp(&a.sum()).then_with(|| a.peer.cmp(&b.peer)));
    others.dedup_by(|a, b| a.peer == b.peer);
    others.truncate(MAX_LIST_PEERS - 1);
    others.push(own);
    others.sort_by_key(|ranked| ranked.peer);
    Ranking {
        restart,
        peers: others,
    }
}

pub fn reliable_count(ranked: usize, one_in: u32) -> usize {
    if ranked <= LIBRARIANS {
        return ranked;
    }
    (ranked / one_in.max(1) as usize).max(LIBRARIANS)
}

fn moved(held: u32, online: u32, settings: &ListSettings, long: bool) -> u32 {
    let period = if long {
        settings.long_period_secs
    } else {
        settings.short_period_secs
    };
    if settings.shift_secs >= period {
        return online;
    }
    let step = (i128::from(online) - i128::from(held)) * i128::from(settings.shift_secs)
        / i128::from(period);
    (i128::from(held) + step).clamp(0, i128::from(WHOLE)) as u32
}

pub fn middle<T: Ord + Copy + Default>(values: impl Iterator<Item = T>) -> T {
    let mut values: Vec<T> = values.collect();
    if values.is_empty() {
        return T::default();
    }
    values.sort_unstable();
    values[(values.len() - 1) / 2]
}

pub fn two_thirds(notes: usize, watchers: usize) -> bool {
    watchers > 0 && 3 * notes >= 2 * watchers
}

fn spread(order: &[&Ranked], places: usize, per_member: usize) -> Vec<[u8; 32]> {
    let mut chosen = Vec::new();
    let mut passed = Vec::new();
    let mut counts: BTreeMap<[u8; 32], usize> = BTreeMap::new();
    for ranked in order {
        if chosen.len() == places {
            return chosen;
        }
        let count = counts.entry(*ranked.member).or_default();
        if *count < per_member {
            *count += 1;
            chosen.push(*ranked.peer);
        } else {
            passed.push(*ranked.peer);
        }
    }
    chosen.extend(passed.into_iter().take(places - chosen.len()));
    chosen
}

pub fn watchers(shift: u64, reliable: &[&Ranked], most: u32) -> Vec<[u8; 32]> {
    let mut drawn: Vec<([u8; 32], &Ranked)> = reliable
        .iter()
        .map(|ranked| {
            let mut bytes = WATCHER_LABEL.to_vec();
            bytes.extend_from_slice(&shift.to_be_bytes());
            bytes.extend_from_slice(&ranked.peer[..]);
            (sha256(&bytes), *ranked)
        })
        .collect();
    drawn.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.peer.cmp(&b.1.peer)));
    let order: Vec<&Ranked> = drawn.into_iter().map(|(_, ranked)| ranked).collect();
    spread(&order, most as usize, MOST_WATCHERS_OF_ONE_MEMBER)
}

fn log2_q32(value: u64) -> u64 {
    let value = value.max(1);
    let whole = u64::from(63 - value.leading_zeros());
    let mut x = if whole <= 62 {
        u128::from(value) << (62 - whole)
    } else {
        u128::from(value) >> (whole - 62)
    };
    let mut fraction = 0u64;
    for _ in 0..32 {
        x = (x * x) >> 62;
        fraction <<= 1;
        if x >= 1 << 63 {
            fraction |= 1;
            x >>= 1;
        }
    }
    (whole << 32) | fraction
}

fn distance(shelf: &str, peer: &[u8; 32]) -> u64 {
    let mut bytes = LIBRARIAN_LABEL.to_vec();
    bytes.extend_from_slice(shelf.as_bytes());
    bytes.extend_from_slice(peer);
    let drawn = sha256(&bytes);
    let mut first = [0u8; 8];
    first.copy_from_slice(&drawn[..8]);
    (64 << 32) - log2_q32(u64::from_be_bytes(first))
}

pub fn librarians(shelf: &str, reliable: &[&Ranked], bandwidth_cap: u32) -> Vec<[u8; 32]> {
    let cap = u64::from(bandwidth_cap)
        .saturating_mul(middle(reliable.iter().map(|ranked| ranked.bandwidth)).max(1));
    let mut keyed: Vec<(&Ranked, u128, u128)> = reliable
        .iter()
        .map(|ranked| {
            (
                *ranked,
                u128::from(distance(shelf, &ranked.peer)),
                u128::from(ranked.bandwidth.min(cap).max(1)),
            )
        })
        .collect();
    keyed.sort_by(|a, b| match (a.1 * b.2).cmp(&(b.1 * a.2)) {
        Ordering::Equal => a.0.peer.cmp(&b.0.peer),
        other => other,
    });
    let order: Vec<&Ranked> = keyed.into_iter().map(|(ranked, _, _)| ranked).collect();
    let mut chosen: Vec<&Ranked> = Vec::new();
    for open in [true, false] {
        for ranked in &order {
            if chosen.len() == LIBRARIANS {
                break;
            }
            if ranked.open == open && chosen.iter().all(|held| held.member != ranked.member) {
                chosen.push(ranked);
            }
        }
    }
    for ranked in &order {
        if chosen.len() == LIBRARIANS {
            break;
        }
        if chosen.iter().all(|held| held.peer != ranked.peer) {
            chosen.push(ranked);
        }
    }
    chosen.into_iter().map(|ranked| *ranked.peer).collect()
}
