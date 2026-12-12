use minicbor::bytes::ByteArray;
use minicbor::{Decode, Encode};

use crate::keys::{MemberKey, PeerKey};
use crate::list::{MAX_LIST_PEERS, Ranking, Seen, WHOLE};
use crate::state::NetworkState;
use crate::types::{MembershipError, SignedEnvelope, decode_strict, encode_cbor};

pub const NOTE_LABEL: &[u8] = b"owc:watchers-note:v1";
pub const RESTART_LABEL: &[u8] = b"owc:restart-list:v1";
pub const MAX_NOTE_BYTES: usize = 640 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct NotePayload {
    #[n(0)]
    pub network_id: ByteArray<32>,
    #[n(1)]
    pub restart: u64,
    #[n(2)]
    pub shift: u64,
    #[n(3)]
    pub watcher: ByteArray<32>,
    #[n(4)]
    pub list: ByteArray<32>,
    #[n(5)]
    pub seen: Vec<Seen>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedNote {
    envelope: SignedEnvelope,
    payload: NotePayload,
}

impl NotePayload {
    fn check(&self) -> Result<(), MembershipError> {
        if self.seen.len() > MAX_LIST_PEERS {
            return Err(MembershipError::new("a note speaks of too many peers"));
        }
        if self
            .seen
            .windows(2)
            .any(|pair| pair[0].peer >= pair[1].peer)
        {
            return Err(MembershipError::new(
                "a note must be sorted by peer id with each peer once",
            ));
        }
        if self.seen.iter().any(|seen| seen.online > WHOLE) {
            return Err(MembershipError::new("a note holds a share above the whole"));
        }
        if self.seen.iter().any(|seen| seen.peer == self.watcher) {
            return Err(MembershipError::new(
                "a note says nothing about its watcher",
            ));
        }
        Ok(())
    }
}

impl SignedNote {
    pub fn sign(payload: NotePayload, watcher: &PeerKey) -> Result<SignedNote, MembershipError> {
        if *payload.watcher != watcher.public() {
            return Err(MembershipError::new("a note is signed by its watcher"));
        }
        payload.check()?;
        let encoded = encode_cbor(&payload);
        if encoded.len() > MAX_NOTE_BYTES {
            return Err(MembershipError::new("a note is too large"));
        }
        let envelope = SignedEnvelope::sign(NOTE_LABEL, encoded, |msg| watcher.sign(msg));
        Ok(SignedNote { envelope, payload })
    }

    pub fn from_envelope(envelope: SignedEnvelope) -> Result<SignedNote, MembershipError> {
        let payload: NotePayload = decode_strict(&envelope.payload, MAX_NOTE_BYTES)?;
        payload.check()?;
        if !envelope.verify(NOTE_LABEL, &payload.watcher) {
            return Err(MembershipError::new("a note's signature is invalid"));
        }
        Ok(SignedNote { envelope, payload })
    }

    pub fn envelope(&self) -> &SignedEnvelope {
        &self.envelope
    }

    pub fn payload(&self) -> &NotePayload {
        &self.payload
    }

    pub fn fingerprint(&self) -> [u8; 32] {
        self.envelope.fingerprint()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct RestartPayload {
    #[n(0)]
    pub network_id: ByteArray<32>,
    #[n(1)]
    pub shift: u64,
    #[n(2)]
    pub signed_by: ByteArray<32>,
    #[n(3)]
    pub ranking: Ranking,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedRestart {
    envelope: SignedEnvelope,
    payload: RestartPayload,
}

impl SignedRestart {
    pub fn sign(
        payload: RestartPayload,
        owner: &MemberKey,
    ) -> Result<SignedRestart, MembershipError> {
        if *payload.signed_by != owner.public() {
            return Err(MembershipError::new(
                "a restart list is signed by the owner it names",
            ));
        }
        if payload.ranking.restart == 0 {
            return Err(MembershipError::new("a restart list counts from one"));
        }
        payload.ranking.check()?;
        let encoded = encode_cbor(&payload);
        if encoded.len() > MAX_NOTE_BYTES {
            return Err(MembershipError::new("a restart list is too large"));
        }
        let envelope = SignedEnvelope::sign(RESTART_LABEL, encoded, |msg| owner.sign(msg));
        Ok(SignedRestart { envelope, payload })
    }

    pub fn from_envelope(envelope: SignedEnvelope) -> Result<SignedRestart, MembershipError> {
        let payload: RestartPayload = decode_strict(&envelope.payload, MAX_NOTE_BYTES)?;
        if payload.ranking.restart == 0 {
            return Err(MembershipError::new("a restart list counts from one"));
        }
        payload.ranking.check()?;
        if !envelope.verify(RESTART_LABEL, &payload.signed_by) {
            return Err(MembershipError::new(
                "a restart list's signature is invalid",
            ));
        }
        Ok(SignedRestart { envelope, payload })
    }

    pub fn check(&self, state: &NetworkState) -> Result<(), MembershipError> {
        if *self.payload.network_id != state.network_id() {
            return Err(MembershipError::new(
                "a restart list belongs to a different network",
            ));
        }
        let owner = state
            .all_records()
            .iter()
            .any(|record| record.is_owner(&self.payload.signed_by));
        if !owner {
            return Err(MembershipError::new(
                "a restart list is signed by someone who is not an owner",
            ));
        }
        Ok(())
    }

    pub fn envelope(&self) -> &SignedEnvelope {
        &self.envelope
    }

    pub fn payload(&self) -> &RestartPayload {
        &self.payload
    }

    pub fn number(&self) -> u64 {
        self.payload.ranking.restart
    }

    pub fn fingerprint(&self) -> [u8; 32] {
        self.envelope.fingerprint()
    }
}
