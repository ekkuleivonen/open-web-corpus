use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;

use minicbor::bytes::ByteArray;
use minicbor::{Decode, Encode};

use crate::keys::{PeerKey, sha256};
use crate::state::NetworkState;
use crate::types::{MembershipError, PeerPass, SignedEnvelope, decode_strict, encode_cbor};

pub const ANNOUNCEMENT_LABEL: &[u8] = b"owc:announcement:v1";
pub const MAX_ANNOUNCEMENT_BYTES: usize = 1280;
pub const MAX_ANNOUNCEMENTS: usize = 100_000;
pub const MAX_ANNOUNCED_ADDRS: usize = 8;
pub const MAX_ANNOUNCED_HOLDERS: usize = 4;
pub const MAX_ANNOUNCED_HOLDER_ADDRS: usize = 2;
pub const MAX_ANNOUNCED_ADDR_CHARS: usize = 128;
pub const MAX_NUMBER_AHEAD_MILLIS: u64 = 24 * 60 * 60 * 1000;
pub const ANNOUNCED_REACHES: [&str; 5] = ["unknown", "open", "easy", "hard", "closed"];

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct AnnouncedOffer {
    #[n(0)]
    pub storage_bytes: Option<u64>,
    #[n(1)]
    pub bandwidth_bytes_per_day: Option<u64>,
    #[n(2)]
    pub cores: Option<u32>,
    #[n(3)]
    pub memory_bytes: Option<u64>,
    #[n(4)]
    pub has_browser: bool,
    #[n(5)]
    pub asking_members: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct AnnouncedHolder {
    #[n(0)]
    pub peer_id: ByteArray<32>,
    #[n(1)]
    pub addrs: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HowToReach {
    pub reach: String,
    pub addrs: Vec<String>,
    pub holders: Vec<AnnouncedHolder>,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct AnnouncementPayload {
    #[n(0)]
    pub network_id: ByteArray<32>,
    #[n(1)]
    pub peer_id: ByteArray<32>,
    #[n(2)]
    pub member_id: ByteArray<32>,
    #[n(3)]
    pub number: u64,
    #[n(4)]
    pub reach: String,
    #[n(5)]
    pub addrs: Vec<String>,
    #[n(6)]
    pub holders: Vec<AnnouncedHolder>,
    #[n(7)]
    pub offer: AnnouncedOffer,
    #[n(8)]
    pub storage_used: u64,
    #[n(9)]
    pub pass: PeerPass,
}

impl AnnouncementPayload {
    pub fn how_to_reach(&self) -> HowToReach {
        HowToReach {
            reach: self.reach.clone(),
            addrs: self.addrs.clone(),
            holders: self.holders.clone(),
        }
    }

    fn check_sizes(&self) -> Result<(), MembershipError> {
        if !ANNOUNCED_REACHES.contains(&self.reach.as_str()) {
            return Err(MembershipError::new("announcement names an unknown reach"));
        }
        if self.addrs.len() > MAX_ANNOUNCED_ADDRS || self.holders.len() > MAX_ANNOUNCED_HOLDERS {
            return Err(MembershipError::new(
                "announcement names too many addresses",
            ));
        }
        let addrs = self
            .addrs
            .iter()
            .chain(self.holders.iter().flat_map(|holder| holder.addrs.iter()));
        for addr in addrs {
            if addr.chars().count() > MAX_ANNOUNCED_ADDR_CHARS {
                return Err(MembershipError::new("announcement address is too long"));
            }
        }
        if self
            .holders
            .iter()
            .any(|holder| holder.addrs.len() > MAX_ANNOUNCED_HOLDER_ADDRS)
        {
            return Err(MembershipError::new(
                "announcement names too many addresses",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedAnnouncement {
    envelope: SignedEnvelope,
    payload: AnnouncementPayload,
}

impl SignedAnnouncement {
    pub fn sign(
        payload: AnnouncementPayload,
        peer: &PeerKey,
    ) -> Result<SignedAnnouncement, MembershipError> {
        if *payload.peer_id != peer.public() {
            return Err(MembershipError::new(
                "an announcement is signed by the peer it names",
            ));
        }
        payload.check_sizes()?;
        let encoded = encode_cbor(&payload);
        if encoded.len() > MAX_ANNOUNCEMENT_BYTES {
            return Err(MembershipError::new("announcement is too large"));
        }
        let envelope = SignedEnvelope::sign(ANNOUNCEMENT_LABEL, encoded, |msg| peer.sign(msg));
        Ok(SignedAnnouncement { envelope, payload })
    }

    pub fn from_envelope(envelope: SignedEnvelope) -> Result<SignedAnnouncement, MembershipError> {
        let payload: AnnouncementPayload =
            decode_strict(&envelope.payload, MAX_ANNOUNCEMENT_BYTES)?;
        payload.check_sizes()?;
        if !envelope.verify(ANNOUNCEMENT_LABEL, &payload.peer_id) {
            return Err(MembershipError::new("announcement signature is invalid"));
        }
        Ok(SignedAnnouncement { envelope, payload })
    }

    pub fn check(&self, state: &NetworkState) -> Result<(), MembershipError> {
        if *self.payload.network_id != state.network_id() {
            return Err(MembershipError::new(
                "announcement belongs to a different network",
            ));
        }
        let parts = state
            .verify_peer_pass(&self.payload.pass, &self.payload.peer_id)
            .map_err(|error| MembershipError::new(format!("announcement pass: {error}")))?;
        if parts.member_id != *self.payload.member_id {
            return Err(MembershipError::new(
                "announcement names a member its pass does not",
            ));
        }
        Ok(())
    }

    pub fn envelope(&self) -> &SignedEnvelope {
        &self.envelope
    }

    pub fn payload(&self) -> &AnnouncementPayload {
        &self.payload
    }

    pub fn peer_id(&self) -> [u8; 32] {
        *self.payload.peer_id
    }

    pub fn member_id(&self) -> [u8; 32] {
        *self.payload.member_id
    }

    pub fn number(&self) -> u64 {
        self.payload.number
    }
}

pub fn unix_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

pub fn next_number(held: Option<u64>, clock: u64) -> u64 {
    match held {
        Some(held) if held < clock.saturating_add(MAX_NUMBER_AHEAD_MILLIS) => (held + 1).max(clock),
        _ => clock,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kept {
    Newer,
    NotNewer,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Kept {
        peer: [u8; 32],
        number: u64,
        envelope: SignedEnvelope,
    },
    Forgot([u8; 32]),
}

const FINGERPRINT_BUCKETS: usize = 1024;
const BUCKET_SHIFT: u32 = 16 - FINGERPRINT_BUCKETS.trailing_zeros();

#[derive(Debug)]
struct Fingerprint {
    buckets: Vec<[u8; 32]>,
    stale: BTreeSet<usize>,
    whole: Option<[u8; 32]>,
}

fn bucket_of(peer_id: &[u8; 32]) -> usize {
    usize::from(u16::from_be_bytes([peer_id[0], peer_id[1]]) >> BUCKET_SHIFT)
}

fn first_of_bucket(bucket: usize) -> [u8; 32] {
    let mut key = [0u8; 32];
    key[..2].copy_from_slice(&((bucket as u16) << BUCKET_SHIFT).to_be_bytes());
    key
}

#[derive(Debug)]
pub struct Announcements {
    by_peer: BTreeMap<[u8; 32], SignedAnnouncement>,
    limit: usize,
    fingerprint: RefCell<Fingerprint>,
    changes: Vec<Change>,
}

impl Announcements {
    pub fn new(limit: usize) -> Announcements {
        Announcements {
            by_peer: BTreeMap::new(),
            limit,
            fingerprint: RefCell::new(Fingerprint {
                buckets: vec![[0; 32]; FINGERPRINT_BUCKETS],
                stale: BTreeSet::new(),
                whole: None,
            }),
            changes: Vec::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.by_peer.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_peer.is_empty()
    }

    pub fn get(&self, peer_id: &[u8; 32]) -> Option<&SignedAnnouncement> {
        self.by_peer.get(peer_id)
    }

    pub fn iter(&self) -> impl Iterator<Item = &SignedAnnouncement> {
        self.by_peer.values()
    }

    fn changed(&mut self, peer_id: &[u8; 32]) {
        let fingerprint = self.fingerprint.get_mut();
        fingerprint.stale.insert(bucket_of(peer_id));
        fingerprint.whole = None;
    }

    pub fn keep(
        &mut self,
        announcement: SignedAnnouncement,
        state: &NetworkState,
    ) -> Result<Kept, MembershipError> {
        let peer_id = announcement.peer_id();
        match self.by_peer.get(&peer_id) {
            Some(held) if held.number() >= announcement.number() => return Ok(Kept::NotNewer),
            None if self.by_peer.len() >= self.limit => {
                return Err(MembershipError::new(
                    "this peer holds as many announcements as it may",
                ));
            }
            _ => {}
        }
        if announcement.number() > unix_millis().saturating_add(MAX_NUMBER_AHEAD_MILLIS) {
            return Err(MembershipError::new(
                "announcement number is too far ahead of this peer's clock",
            ));
        }
        announcement.check(state)?;
        self.changes.push(Change::Kept {
            peer: peer_id,
            number: announcement.number(),
            envelope: announcement.envelope().clone(),
        });
        self.by_peer.insert(peer_id, announcement);
        self.changed(&peer_id);
        Ok(Kept::Newer)
    }

    pub fn forget(&mut self, peer_id: &[u8; 32]) -> bool {
        self.changes.push(Change::Forgot(*peer_id));
        if self.by_peer.remove(peer_id).is_none() {
            return false;
        }
        self.changed(peer_id);
        true
    }

    pub fn forget_where(&mut self, gone: impl Fn(&SignedAnnouncement) -> bool) -> usize {
        let doomed: Vec<[u8; 32]> = self
            .by_peer
            .iter()
            .filter(|(_, announcement)| gone(announcement))
            .map(|(peer_id, _)| *peer_id)
            .collect();
        for peer_id in &doomed {
            self.forget(peer_id);
        }
        doomed.len()
    }

    pub fn forget_member(&mut self, member_id: &[u8; 32]) -> usize {
        self.forget_where(|announcement| announcement.member_id() == *member_id)
    }

    pub fn forget_without_pass(&mut self, state: &NetworkState) -> usize {
        let admins = state.known_admins();
        self.forget_where(|announcement| {
            state.is_removed(&announcement.member_id())
                || announcement
                    .payload()
                    .pass
                    .approved_by()
                    .is_none_or(|by| !admins.contains(&by))
        })
    }

    pub fn take_changes(&mut self) -> Vec<Change> {
        std::mem::take(&mut self.changes)
    }

    fn bucket_hash(&self, bucket: usize) -> [u8; 32] {
        let start = Bound::Included(first_of_bucket(bucket));
        let end = if bucket + 1 < FINGERPRINT_BUCKETS {
            Bound::Excluded(first_of_bucket(bucket + 1))
        } else {
            Bound::Unbounded
        };
        let mut bytes = Vec::new();
        for (peer_id, announcement) in self.by_peer.range((start, end)) {
            bytes.extend_from_slice(peer_id);
            bytes.extend_from_slice(&announcement.number().to_be_bytes());
        }
        if bytes.is_empty() {
            return [0; 32];
        }
        sha256(&bytes)
    }

    pub fn fingerprint(&self) -> [u8; 32] {
        let mut fingerprint = self.fingerprint.borrow_mut();
        if let Some(whole) = fingerprint.whole {
            return whole;
        }
        for bucket in std::mem::take(&mut fingerprint.stale) {
            fingerprint.buckets[bucket] = self.bucket_hash(bucket);
        }
        let whole = sha256(fingerprint.buckets.as_flattened());
        fingerprint.whole = Some(whole);
        whole
    }

    pub fn numbers_after(
        &self,
        after: Option<[u8; 32]>,
        limit: usize,
    ) -> (Vec<([u8; 32], u64)>, bool) {
        let range: Box<dyn Iterator<Item = (&[u8; 32], &SignedAnnouncement)>> = match after {
            Some(key) => Box::new(
                self.by_peer
                    .range((std::ops::Bound::Excluded(key), std::ops::Bound::Unbounded)),
            ),
            None => Box::new(self.by_peer.iter()),
        };
        let mut numbers: Vec<([u8; 32], u64)> = range
            .take(limit + 1)
            .map(|(peer_id, announcement)| (*peer_id, announcement.number()))
            .collect();
        let has_more = numbers.len() > limit;
        numbers.truncate(limit);
        (numbers, has_more)
    }

    pub fn wanted(&self, numbers: &[([u8; 32], u64)]) -> Vec<[u8; 32]> {
        numbers
            .iter()
            .filter(|(peer_id, number)| {
                self.by_peer
                    .get(peer_id)
                    .is_none_or(|held| held.number() < *number)
            })
            .map(|(peer_id, _)| *peer_id)
            .collect()
    }
}
