use std::collections::BTreeMap;

use minicbor::bytes::ByteArray;
use minicbor::{Decode, Encode};

use crate::keys::{PeerKey, sha256};
use crate::state::NetworkState;
use crate::types::{MembershipError, PeerPass, SignedEnvelope, decode_strict, encode_cbor};

pub const ANNOUNCEMENT_LABEL: &[u8] = b"owc:announcement:v1";
pub const MAX_ANNOUNCEMENT_BYTES: usize = 4 * 1024;
pub const MAX_ANNOUNCEMENTS: usize = 100_000;
pub const MAX_ANNOUNCED_ADDRS: usize = 8;
pub const MAX_ANNOUNCED_HOLDERS: usize = 4;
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
            .any(|holder| holder.addrs.len() > MAX_ANNOUNCED_ADDRS)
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

#[derive(Debug)]
pub struct Announcements {
    by_peer: BTreeMap<[u8; 32], SignedAnnouncement>,
    limit: usize,
    sum: [u64; 4],
    changes: Vec<Change>,
}

fn part_of_fingerprint(peer_id: &[u8; 32], number: u64) -> [u64; 4] {
    let mut bytes = [0u8; 40];
    bytes[..32].copy_from_slice(peer_id);
    bytes[32..].copy_from_slice(&number.to_be_bytes());
    let hash = sha256(&bytes);
    std::array::from_fn(|limb| {
        let start = 24 - limb * 8;
        u64::from_be_bytes(hash[start..start + 8].try_into().unwrap())
    })
}

fn add(sum: &mut [u64; 4], part: [u64; 4]) {
    let mut carry = false;
    for (limb, value) in sum.iter_mut().zip(part) {
        let (first, over_first) = limb.overflowing_add(value);
        let (second, over_second) = first.overflowing_add(u64::from(carry));
        *limb = second;
        carry = over_first || over_second;
    }
}

fn subtract(sum: &mut [u64; 4], part: [u64; 4]) {
    let mut borrow = false;
    for (limb, value) in sum.iter_mut().zip(part) {
        let (first, under_first) = limb.overflowing_sub(value);
        let (second, under_second) = first.overflowing_sub(u64::from(borrow));
        *limb = second;
        borrow = under_first || under_second;
    }
}

impl Announcements {
    pub fn new(limit: usize) -> Announcements {
        Announcements {
            by_peer: BTreeMap::new(),
            limit,
            sum: [0; 4],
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
        add(
            &mut self.sum,
            part_of_fingerprint(&peer_id, announcement.number()),
        );
        self.changes.push(Change::Kept {
            peer: peer_id,
            number: announcement.number(),
            envelope: announcement.envelope().clone(),
        });
        if let Some(old) = self.by_peer.insert(peer_id, announcement) {
            subtract(&mut self.sum, part_of_fingerprint(&peer_id, old.number()));
        }
        Ok(Kept::Newer)
    }

    pub fn forget(&mut self, peer_id: &[u8; 32]) -> bool {
        self.changes.push(Change::Forgot(*peer_id));
        let Some(old) = self.by_peer.remove(peer_id) else {
            return false;
        };
        subtract(&mut self.sum, part_of_fingerprint(peer_id, old.number()));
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

    pub fn fingerprint(&self) -> [u8; 32] {
        let mut bytes = [0u8; 32];
        for (limb, value) in self.sum.iter().enumerate() {
            let start = 24 - limb * 8;
            bytes[start..start + 8].copy_from_slice(&value.to_be_bytes());
        }
        bytes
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
