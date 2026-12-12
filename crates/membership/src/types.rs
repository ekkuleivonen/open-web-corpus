use std::collections::BTreeSet;
use std::fmt;

use minicbor::bytes::{ByteArray, ByteVec};
use minicbor::data::Type;
use minicbor::{Decode, Decoder, Encode};

use crate::keys::{MemberKey, sha256, signature_holds};

pub const RECORD_LABEL: &[u8] = b"owc:network-record:v1";
pub const APPROVAL_LABEL: &[u8] = b"owc:member-approval:v1";
pub const PEER_PASS_LABEL: &[u8] = b"owc:peer-pass:v1";
pub const REMOVED_MEMBER_LABEL: &[u8] = b"owc:removed-member:v1";
pub const ACCESS_REQUEST_LABEL: &[u8] = b"owc:access-request:v1";

pub const MAX_NETWORK_NAME_BYTES: usize = 128;
pub const MAX_RULES_BYTES: usize = 16_384;
pub const MAX_NOTE_CHARS: usize = 280;
pub const MAX_ADMINS: usize = 1_024;
pub const MAX_FORMER_ADMINS: usize = 4_096;
pub const MAX_OWNERS: usize = 256;
pub const MAX_RECORD_ENVELOPE_BYTES: usize = 64 * 1024;
pub const MAX_SMALL_ENVELOPE_BYTES: usize = 4 * 1024;

pub const MIN_PER_PEER_RPS: u32 = 1;
pub const MAX_PER_PEER_RPS: u32 = 100;
pub const MIN_PER_NETWORK_RPS: u32 = 1;
pub const MAX_PER_NETWORK_RPS: u32 = 10_000;
pub const MIN_CRAWL_PAGES: u64 = 1;
pub const MAX_CRAWL_PAGES: u64 = 100_000_000;
pub const MIN_DOCUMENT_BYTES: u64 = 1024;
pub const MAX_DOCUMENT_BYTES: u64 = 256 * 1024 * 1024;
pub const MIN_PARSE_MEMORY_BYTES: u64 = 16 * 1024 * 1024;
pub const MAX_PARSE_MEMORY_BYTES: u64 = 16 * 1024 * 1024 * 1024;
pub const MIN_PARSE_TIME_SECS: u64 = 1;
pub const MAX_PARSE_TIME_SECS: u64 = 600;
pub const MIN_COPIES: u32 = 1;
pub const MAX_COPIES: u32 = 16;
pub const MIN_SHIFT_SECS: u64 = 60;
pub const MAX_SHIFT_SECS: u64 = 7 * 24 * 60 * 60;
pub const MAX_WATCHERS: u32 = 15;
pub const MAX_RELIABLE_ONE_IN: u32 = 100;
pub const MAX_PERIOD_SECS: u64 = 365 * 24 * 60 * 60;
pub const MAX_BANDWIDTH_CAP: u32 = 1_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MembershipError(String);

impl MembershipError {
    pub fn new(message: impl Into<String>) -> MembershipError {
        MembershipError(message.into())
    }
}

impl fmt::Display for MembershipError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for MembershipError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PassError {
    NetworkMismatch,
    PeerMismatch,
    MemberMismatch,
    BadSignature,
    UnknownAdmin([u8; 32]),
    RemovedMember([u8; 32]),
    Malformed(String),
}

impl fmt::Display for PassError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PassError::NetworkMismatch => f.write_str("membership pass is for a different network"),
            PassError::PeerMismatch => f.write_str("membership pass does not match peer id"),
            PassError::MemberMismatch => {
                f.write_str("membership pass member id does not match approval")
            }
            PassError::BadSignature => f.write_str("membership pass signature is invalid"),
            PassError::UnknownAdmin(_) => f.write_str("membership pass signed by an unknown admin"),
            PassError::RemovedMember(_) => f.write_str("member is on the removed list"),
            PassError::Malformed(message) => write!(f, "malformed membership pass: {message}"),
        }
    }
}

impl std::error::Error for PassError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemberRole {
    Owner,
    Admin,
    Member,
    Removed,
    Pending,
}

impl MemberRole {
    pub fn as_str(self) -> &'static str {
        match self {
            MemberRole::Owner => "owner",
            MemberRole::Admin => "admin",
            MemberRole::Member => "member",
            MemberRole::Removed => "removed",
            MemberRole::Pending => "pending",
        }
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum CborKey {
    Unsigned(u64),
    Negative(u64),
    Bytes(Vec<u8>),
    Text(String),
    Other(Vec<u8>),
}

fn canonical_arg_len(value: u64) -> usize {
    if value < 24 {
        1
    } else if value <= u8::MAX as u64 {
        2
    } else if value <= u16::MAX as u64 {
        3
    } else if value <= u32::MAX as u64 {
        5
    } else {
        9
    }
}

fn scan_cbor_key(decoder: &mut Decoder<'_>, depth: usize) -> Result<CborKey, MembershipError> {
    if depth > 32 {
        return Err(MembershipError::new("CBOR nesting exceeds limit"));
    }
    let start = decoder.position();
    let datatype = decoder
        .datatype()
        .map_err(|error| MembershipError::new(format!("invalid CBOR: {error}")))?;
    match datatype {
        Type::U8 | Type::U16 | Type::U32 | Type::U64 => {
            let value = decoder.u64().map_err(|error| {
                MembershipError::new(format!("invalid CBOR integer key: {error}"))
            })?;
            if decoder.position() - start != canonical_arg_len(value) {
                return Err(MembershipError::new("non-canonical CBOR integer map key"));
            }
            Ok(CborKey::Unsigned(value))
        }
        Type::I8 | Type::I16 | Type::I32 | Type::I64 => {
            let value = decoder.int().map_err(|error| {
                MembershipError::new(format!("invalid CBOR integer key: {error}"))
            })?;
            let raw = i128::from(value);
            if raw >= 0 {
                let u = raw as u64;
                if decoder.position() - start != canonical_arg_len(u) {
                    return Err(MembershipError::new("non-canonical CBOR integer map key"));
                }
                Ok(CborKey::Unsigned(u))
            } else {
                let n = (-1i128 - raw) as u64;
                if decoder.position() - start != canonical_arg_len(n) {
                    return Err(MembershipError::new("non-canonical CBOR integer map key"));
                }
                Ok(CborKey::Negative(n))
            }
        }
        Type::Bytes => {
            let bytes = decoder.bytes().map_err(|error| {
                MembershipError::new(format!("invalid CBOR bytes key: {error}"))
            })?;
            Ok(CborKey::Bytes(bytes.to_vec()))
        }
        Type::String => {
            let text = decoder
                .str()
                .map_err(|error| MembershipError::new(format!("invalid CBOR text key: {error}")))?;
            Ok(CborKey::Text(text.to_owned()))
        }
        _ => {
            scan_cbor_value(decoder, depth + 1)?;
            let end = decoder.position();
            Ok(CborKey::Other(decoder.input()[start..end].to_vec()))
        }
    }
}

fn verify_cbor_no_duplicate_keys(bytes: &[u8]) -> Result<(), MembershipError> {
    let mut decoder = Decoder::new(bytes);
    scan_cbor_value(&mut decoder, 0)?;
    if decoder.position() != bytes.len() {
        return Err(MembershipError::new("trailing bytes after CBOR value"));
    }
    Ok(())
}

fn scan_cbor_value(decoder: &mut Decoder<'_>, depth: usize) -> Result<(), MembershipError> {
    if depth > 32 {
        return Err(MembershipError::new("CBOR nesting exceeds limit"));
    }
    let datatype = decoder
        .datatype()
        .map_err(|error| MembershipError::new(format!("invalid CBOR: {error}")))?;
    match datatype {
        Type::Map | Type::MapIndef => {
            let count = decoder
                .map()
                .map_err(|error| MembershipError::new(format!("invalid CBOR map: {error}")))?;
            let mut seen_keys: BTreeSet<CborKey> = BTreeSet::new();
            match count {
                Some(len) => {
                    for _ in 0..len {
                        let key = scan_cbor_key(decoder, depth + 1)?;
                        if !seen_keys.insert(key) {
                            return Err(MembershipError::new("duplicate CBOR map key"));
                        }
                        scan_cbor_value(decoder, depth + 1)?;
                    }
                }
                None => {
                    while decoder.datatype().ok() != Some(Type::Break) {
                        let key = scan_cbor_key(decoder, depth + 1)?;
                        if !seen_keys.insert(key) {
                            return Err(MembershipError::new("duplicate CBOR map key"));
                        }
                        scan_cbor_value(decoder, depth + 1)?;
                    }
                    let pos = decoder.position();
                    decoder.set_position(pos + 1);
                }
            }
        }
        Type::Array | Type::ArrayIndef => {
            let count = decoder
                .array()
                .map_err(|error| MembershipError::new(format!("invalid CBOR array: {error}")))?;
            match count {
                Some(len) => {
                    for _ in 0..len {
                        scan_cbor_value(decoder, depth + 1)?;
                    }
                }
                None => {
                    while decoder.datatype().ok() != Some(Type::Break) {
                        scan_cbor_value(decoder, depth + 1)?;
                    }
                    let pos = decoder.position();
                    decoder.set_position(pos + 1);
                }
            }
        }
        _ => {
            decoder
                .skip()
                .map_err(|error| MembershipError::new(format!("invalid CBOR value: {error}")))?;
        }
    }
    Ok(())
}

pub fn decode_strict<T>(bytes: &[u8], max_bytes: usize) -> Result<T, MembershipError>
where
    T: for<'b> Decode<'b, ()>,
{
    if bytes.len() > max_bytes {
        return Err(MembershipError::new(format!(
            "CBOR payload exceeds {max_bytes} byte limit"
        )));
    }
    verify_cbor_no_duplicate_keys(bytes)?;
    minicbor::decode(bytes).map_err(|error| MembershipError::new(format!("invalid CBOR: {error}")))
}

pub fn encode_cbor<T: Encode<()>>(value: &T) -> Vec<u8> {
    minicbor::to_vec(value).expect("encoding CBOR into memory cannot fail")
}

fn signed_message(label: &[u8], payload: &[u8]) -> Vec<u8> {
    let mut message = Vec::with_capacity(label.len() + payload.len());
    message.extend_from_slice(label);
    message.extend_from_slice(payload);
    message
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct SignedEnvelope {
    #[n(0)]
    pub payload: ByteVec,
    #[n(1)]
    pub signature: ByteArray<64>,
}

impl SignedEnvelope {
    pub fn sign<F>(label: &[u8], payload: Vec<u8>, sign_fn: F) -> SignedEnvelope
    where
        F: FnOnce(&[u8]) -> [u8; 64],
    {
        let message = signed_message(label, &payload);
        let signature = sign_fn(&message);
        SignedEnvelope {
            payload: ByteVec::from(payload),
            signature: ByteArray::from(signature),
        }
    }

    pub fn verify(&self, label: &[u8], public: &[u8; 32]) -> bool {
        let message = signed_message(label, &self.payload);
        signature_holds(public, &message, &self.signature)
    }

    pub fn fingerprint(&self) -> [u8; 32] {
        let mut bytes = Vec::with_capacity(self.payload.len() + 64);
        bytes.extend_from_slice(&self.payload);
        bytes.extend_from_slice(&self.signature[..]);
        sha256(&bytes)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default, Encode, Decode)]
#[cbor(map)]
pub struct NetworkCapabilities {
    #[n(0)]
    pub honour_robots_txt: bool,
    #[n(1)]
    pub browser_rendering: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct NetworkLimits {
    #[n(0)]
    pub per_peer_requests_per_sec: u32,
    #[n(1)]
    pub per_network_requests_per_sec: u32,
    #[n(2)]
    pub max_crawl_pages: u64,
    #[n(3)]
    pub max_document_bytes: u64,
    #[n(4)]
    pub max_parse_memory_bytes: u64,
    #[n(5)]
    pub max_parse_time_secs: u64,
}

impl Default for NetworkLimits {
    fn default() -> NetworkLimits {
        NetworkLimits {
            per_peer_requests_per_sec: 1,
            per_network_requests_per_sec: 10,
            max_crawl_pages: 1_000_000,
            max_document_bytes: 24 * 1024 * 1024,
            max_parse_memory_bytes: 1024 * 1024 * 1024,
            max_parse_time_secs: 30,
        }
    }
}

impl NetworkLimits {
    pub fn validate(&self) -> Result<(), MembershipError> {
        if !(MIN_PER_PEER_RPS..=MAX_PER_PEER_RPS).contains(&self.per_peer_requests_per_sec) {
            return Err(MembershipError::new(
                "per_peer_requests_per_sec is outside allowed limits",
            ));
        }
        if !(MIN_PER_NETWORK_RPS..=MAX_PER_NETWORK_RPS).contains(&self.per_network_requests_per_sec)
        {
            return Err(MembershipError::new(
                "per_network_requests_per_sec is outside allowed limits",
            ));
        }
        if self.per_network_requests_per_sec < self.per_peer_requests_per_sec {
            return Err(MembershipError::new(
                "per_network_requests_per_sec cannot be less than per_peer_requests_per_sec",
            ));
        }
        if !(MIN_CRAWL_PAGES..=MAX_CRAWL_PAGES).contains(&self.max_crawl_pages) {
            return Err(MembershipError::new(
                "max_crawl_pages is outside allowed limits",
            ));
        }
        if !(MIN_DOCUMENT_BYTES..=MAX_DOCUMENT_BYTES).contains(&self.max_document_bytes) {
            return Err(MembershipError::new(
                "max_document_bytes is outside allowed limits",
            ));
        }
        if !(MIN_PARSE_MEMORY_BYTES..=MAX_PARSE_MEMORY_BYTES).contains(&self.max_parse_memory_bytes)
        {
            return Err(MembershipError::new(
                "max_parse_memory_bytes is outside allowed limits",
            ));
        }
        if !(MIN_PARSE_TIME_SECS..=MAX_PARSE_TIME_SECS).contains(&self.max_parse_time_secs) {
            return Err(MembershipError::new(
                "max_parse_time_secs is outside allowed limits",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct ListSettings {
    #[n(0)]
    pub shift_secs: u64,
    #[n(1)]
    pub watchers: u32,
    #[n(2)]
    pub reliable_one_in: u32,
    #[n(3)]
    pub long_period_secs: u64,
    #[n(4)]
    pub short_period_secs: u64,
    #[n(5)]
    pub bandwidth_cap: u32,
}

impl Default for ListSettings {
    fn default() -> ListSettings {
        ListSettings {
            shift_secs: 6 * 60 * 60,
            watchers: 7,
            reliable_one_in: 3,
            long_period_secs: 30 * 24 * 60 * 60,
            short_period_secs: 7 * 24 * 60 * 60,
            bandwidth_cap: 10,
        }
    }
}

impl ListSettings {
    pub fn validate(&self) -> Result<(), MembershipError> {
        if !(MIN_SHIFT_SECS..=MAX_SHIFT_SECS).contains(&self.shift_secs) {
            return Err(MembershipError::new("shift_secs is outside allowed limits"));
        }
        if !(1..=MAX_WATCHERS).contains(&self.watchers) {
            return Err(MembershipError::new("watchers is outside allowed limits"));
        }
        if !(1..=MAX_RELIABLE_ONE_IN).contains(&self.reliable_one_in) {
            return Err(MembershipError::new(
                "reliable_one_in is outside allowed limits",
            ));
        }
        let periods = self.shift_secs..=MAX_PERIOD_SECS;
        if !periods.contains(&self.long_period_secs) || !periods.contains(&self.short_period_secs) {
            return Err(MembershipError::new(
                "a period is shorter than a shift or longer than a year",
            ));
        }
        if self.short_period_secs > self.long_period_secs {
            return Err(MembershipError::new(
                "short_period_secs cannot be longer than long_period_secs",
            ));
        }
        if !(1..=MAX_BANDWIDTH_CAP).contains(&self.bandwidth_cap) {
            return Err(MembershipError::new(
                "bandwidth_cap is outside allowed limits",
            ));
        }
        Ok(())
    }

    pub fn shift_millis(&self) -> u64 {
        self.shift_secs * 1000
    }

    pub fn shift_at(&self, unix_millis: u64) -> u64 {
        unix_millis / self.shift_millis()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct NetworkSettings {
    #[n(0)]
    pub name: String,
    #[n(1)]
    pub rules: String,
    #[n(2)]
    pub capabilities: NetworkCapabilities,
    #[n(3)]
    pub limits: NetworkLimits,
    #[n(4)]
    pub copies: u32,
    #[n(5)]
    pub list: ListSettings,
}

impl NetworkSettings {
    pub fn default_for(name: impl Into<String>) -> NetworkSettings {
        NetworkSettings {
            name: name.into(),
            rules: String::new(),
            capabilities: NetworkCapabilities::default(),
            limits: NetworkLimits::default(),
            copies: 3,
            list: ListSettings::default(),
        }
    }

    pub fn validate(&self) -> Result<(), MembershipError> {
        let trimmed = self.name.trim();
        if trimmed.is_empty() || self.name.len() > MAX_NETWORK_NAME_BYTES {
            return Err(MembershipError::new(format!(
                "network name must be non-empty and at most {MAX_NETWORK_NAME_BYTES} bytes"
            )));
        }
        if self.rules.len() > MAX_RULES_BYTES {
            return Err(MembershipError::new(format!(
                "rules must be at most {MAX_RULES_BYTES} bytes"
            )));
        }
        if !(MIN_COPIES..=MAX_COPIES).contains(&self.copies) {
            return Err(MembershipError::new("copies is outside allowed limits"));
        }
        self.list.validate()?;
        self.limits.validate()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct NetworkRecordPayload {
    #[n(0)]
    pub version: u64,
    #[n(1)]
    pub network_id: Option<ByteArray<32>>,
    #[n(2)]
    pub prev_fingerprint: Option<ByteArray<32>>,
    #[n(3)]
    pub settings: NetworkSettings,
    #[n(4)]
    pub admins: Vec<ByteArray<32>>,
    #[n(5)]
    pub former_admins: Vec<ByteArray<32>>,
    #[n(6)]
    pub owners: Vec<ByteArray<32>>,
    #[n(7)]
    pub signed_by: ByteArray<32>,
}

pub fn check_sorted_unique(
    ids: &[ByteArray<32>],
    max_len: usize,
    label: &str,
) -> Result<(), MembershipError> {
    if ids.len() > max_len {
        return Err(MembershipError::new(format!(
            "{label} exceeds maximum size {max_len}"
        )));
    }
    for pair in ids.windows(2) {
        if pair[0][..] >= pair[1][..] {
            return Err(MembershipError::new(format!(
                "{label} must be strictly sorted and unique"
            )));
        }
    }
    Ok(())
}

impl NetworkRecordPayload {
    pub fn validate_common(&self) -> Result<(), MembershipError> {
        if self.version == 0 {
            return Err(MembershipError::new("network record version must be >= 1"));
        }
        self.settings.validate()?;
        check_sorted_unique(&self.admins, MAX_ADMINS, "admins")?;
        check_sorted_unique(&self.former_admins, MAX_FORMER_ADMINS, "former_admins")?;
        check_sorted_unique(&self.owners, MAX_OWNERS, "owners")?;
        if self.owners.is_empty() {
            return Err(MembershipError::new(
                "network record must have at least one owner",
            ));
        }
        for owner in &self.owners {
            if !self.admins.contains(owner) {
                return Err(MembershipError::new("every owner must also be an admin"));
            }
        }
        if self.version == 1 {
            if self.network_id.is_some() || self.prev_fingerprint.is_some() {
                return Err(MembershipError::new(
                    "version 1 network record must not set network_id or prev_fingerprint",
                ));
            }
            if !self.former_admins.is_empty() {
                return Err(MembershipError::new(
                    "version 1 network record cannot have former_admins",
                ));
            }
            if !self.owners.contains(&self.signed_by) {
                return Err(MembershipError::new(
                    "version 1 network record must be signed by one of its owners",
                ));
            }
        } else if self.network_id.is_none() || self.prev_fingerprint.is_none() {
            return Err(MembershipError::new(
                "network record version > 1 must set network_id and prev_fingerprint",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedNetworkRecord {
    envelope: SignedEnvelope,
    payload: NetworkRecordPayload,
    fingerprint: [u8; 32],
}

impl SignedNetworkRecord {
    pub fn from_envelope(envelope: SignedEnvelope) -> Result<SignedNetworkRecord, MembershipError> {
        let payload: NetworkRecordPayload =
            decode_strict(&envelope.payload, MAX_RECORD_ENVELOPE_BYTES)?;
        payload.validate_common()?;
        if !envelope.verify(RECORD_LABEL, &payload.signed_by) {
            return Err(MembershipError::new("network record signature is invalid"));
        }
        let fingerprint = envelope.fingerprint();
        Ok(SignedNetworkRecord {
            envelope,
            payload,
            fingerprint,
        })
    }

    pub fn sign_genesis(
        settings: NetworkSettings,
        owner: &MemberKey,
    ) -> Result<SignedNetworkRecord, MembershipError> {
        let owner_id = ByteArray::from(owner.public());
        let payload = NetworkRecordPayload {
            version: 1,
            network_id: None,
            prev_fingerprint: None,
            settings,
            admins: vec![owner_id],
            former_admins: Vec::new(),
            owners: vec![owner_id],
            signed_by: owner_id,
        };
        payload.validate_common()?;
        let encoded = encode_cbor(&payload);
        if encoded.len() > MAX_RECORD_ENVELOPE_BYTES {
            return Err(MembershipError::new(format!(
                "network record payload exceeds {MAX_RECORD_ENVELOPE_BYTES} bytes"
            )));
        }
        let envelope = SignedEnvelope::sign(RECORD_LABEL, encoded, |msg| owner.sign(msg));
        if encode_cbor(&envelope).len() > MAX_RECORD_ENVELOPE_BYTES {
            return Err(MembershipError::new(format!(
                "signed network record exceeds {MAX_RECORD_ENVELOPE_BYTES} bytes"
            )));
        }
        let fingerprint = envelope.fingerprint();
        Ok(SignedNetworkRecord {
            envelope,
            payload,
            fingerprint,
        })
    }

    pub(crate) fn sign_payload(
        payload: NetworkRecordPayload,
        signer: &MemberKey,
    ) -> Result<SignedNetworkRecord, MembershipError> {
        if payload.signed_by[..] != signer.public() {
            return Err(MembershipError::new(
                "signer key does not match payload signed_by",
            ));
        }
        payload.validate_common()?;
        let encoded = encode_cbor(&payload);
        if encoded.len() > MAX_RECORD_ENVELOPE_BYTES {
            return Err(MembershipError::new(format!(
                "network record payload exceeds {MAX_RECORD_ENVELOPE_BYTES} bytes"
            )));
        }
        let envelope = SignedEnvelope::sign(RECORD_LABEL, encoded, |msg| signer.sign(msg));
        if encode_cbor(&envelope).len() > MAX_RECORD_ENVELOPE_BYTES {
            return Err(MembershipError::new(format!(
                "signed network record exceeds {MAX_RECORD_ENVELOPE_BYTES} bytes"
            )));
        }
        let fingerprint = envelope.fingerprint();
        Ok(SignedNetworkRecord {
            envelope,
            payload,
            fingerprint,
        })
    }

    pub fn envelope(&self) -> &SignedEnvelope {
        &self.envelope
    }

    pub fn payload(&self) -> &NetworkRecordPayload {
        &self.payload
    }

    pub fn fingerprint(&self) -> [u8; 32] {
        self.fingerprint
    }

    pub fn version(&self) -> u64 {
        self.payload.version
    }

    pub fn network_id(&self) -> [u8; 32] {
        match self.payload.network_id {
            Some(id) => *id,
            None => self.fingerprint,
        }
    }

    pub fn signed_by(&self) -> [u8; 32] {
        *self.payload.signed_by
    }

    pub fn is_admin(&self, member_id: &[u8; 32]) -> bool {
        self.payload
            .admins
            .binary_search(&ByteArray::from(*member_id))
            .is_ok()
    }

    pub fn is_owner(&self, member_id: &[u8; 32]) -> bool {
        self.payload
            .owners
            .binary_search(&ByteArray::from(*member_id))
            .is_ok()
    }

    pub fn is_admin_or_former(&self, member_id: &[u8; 32]) -> bool {
        let key = ByteArray::from(*member_id);
        self.payload.admins.binary_search(&key).is_ok()
            || self.payload.former_admins.binary_search(&key).is_ok()
    }

    pub fn all_admin_ids(&self) -> BTreeSet<[u8; 32]> {
        let mut set = BTreeSet::new();
        for id in &self.payload.admins {
            set.insert(**id);
        }
        for id in &self.payload.former_admins {
            set.insert(**id);
        }
        set
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct MemberApprovalPayload {
    #[n(0)]
    pub network_id: ByteArray<32>,
    #[n(1)]
    pub member_id: ByteArray<32>,
    #[n(2)]
    pub approved_at: i64,
    #[n(3)]
    pub approved_by: ByteArray<32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedMemberApproval {
    envelope: SignedEnvelope,
    payload: MemberApprovalPayload,
    fingerprint: [u8; 32],
}

impl SignedMemberApproval {
    pub fn sign(
        network_id: [u8; 32],
        member_id: [u8; 32],
        approved_at: i64,
        admin: &MemberKey,
    ) -> SignedMemberApproval {
        let payload = MemberApprovalPayload {
            network_id: ByteArray::from(network_id),
            member_id: ByteArray::from(member_id),
            approved_at,
            approved_by: ByteArray::from(admin.public()),
        };
        let encoded = encode_cbor(&payload);
        let envelope = SignedEnvelope::sign(APPROVAL_LABEL, encoded, |msg| admin.sign(msg));
        let fingerprint = envelope.fingerprint();
        SignedMemberApproval {
            envelope,
            payload,
            fingerprint,
        }
    }

    pub fn from_envelope(
        envelope: SignedEnvelope,
    ) -> Result<SignedMemberApproval, MembershipError> {
        let payload: MemberApprovalPayload =
            decode_strict(&envelope.payload, MAX_SMALL_ENVELOPE_BYTES)?;
        if !envelope.verify(APPROVAL_LABEL, &payload.approved_by) {
            return Err(MembershipError::new("member approval signature is invalid"));
        }
        let fingerprint = envelope.fingerprint();
        Ok(SignedMemberApproval {
            envelope,
            payload,
            fingerprint,
        })
    }

    pub fn envelope(&self) -> &SignedEnvelope {
        &self.envelope
    }

    pub fn payload(&self) -> &MemberApprovalPayload {
        &self.payload
    }

    pub fn fingerprint(&self) -> [u8; 32] {
        self.fingerprint
    }

    pub fn network_id(&self) -> [u8; 32] {
        *self.payload.network_id
    }

    pub fn member_id(&self) -> [u8; 32] {
        *self.payload.member_id
    }

    pub fn approved_by(&self) -> [u8; 32] {
        *self.payload.approved_by
    }

    pub fn approved_at(&self) -> i64 {
        self.payload.approved_at
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct PeerBindingPayload {
    #[n(0)]
    pub network_id: ByteArray<32>,
    #[n(1)]
    pub member_id: ByteArray<32>,
    #[n(2)]
    pub peer_id: ByteArray<32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct PeerPass {
    #[n(0)]
    pub approval: SignedEnvelope,
    #[n(1)]
    pub peer_binding: SignedEnvelope,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedPassParts {
    pub network_id: [u8; 32],
    pub member_id: [u8; 32],
    pub peer_id: [u8; 32],
    pub approved_by: [u8; 32],
    pub approval: SignedMemberApproval,
}

impl PeerPass {
    pub fn sign(
        approval: &SignedMemberApproval,
        peer_id: [u8; 32],
        member: &MemberKey,
    ) -> Result<PeerPass, MembershipError> {
        if approval.member_id() != member.public() {
            return Err(MembershipError::new(
                "member key does not match member approval",
            ));
        }
        let binding = PeerBindingPayload {
            network_id: ByteArray::from(approval.network_id()),
            member_id: ByteArray::from(member.public()),
            peer_id: ByteArray::from(peer_id),
        };
        let encoded = encode_cbor(&binding);
        let peer_binding = SignedEnvelope::sign(PEER_PASS_LABEL, encoded, |msg| member.sign(msg));
        Ok(PeerPass {
            approval: approval.envelope().clone(),
            peer_binding,
        })
    }

    pub fn approved_by(&self) -> Option<[u8; 32]> {
        decode_strict::<MemberApprovalPayload>(&self.approval.payload, MAX_SMALL_ENVELOPE_BYTES)
            .ok()
            .map(|payload| *payload.approved_by)
    }

    pub fn verify_binding(
        &self,
        expected_network_id: &[u8; 32],
        expected_peer_id: &[u8; 32],
    ) -> Result<VerifiedPassParts, PassError> {
        let approval_payload: MemberApprovalPayload =
            decode_strict(&self.approval.payload, MAX_SMALL_ENVELOPE_BYTES)
                .map_err(|error| PassError::Malformed(error.to_string()))?;
        if !self
            .approval
            .verify(APPROVAL_LABEL, &approval_payload.approved_by)
        {
            return Err(PassError::BadSignature);
        }
        let binding_payload: PeerBindingPayload =
            decode_strict(&self.peer_binding.payload, MAX_SMALL_ENVELOPE_BYTES)
                .map_err(|error| PassError::Malformed(error.to_string()))?;
        if !self
            .peer_binding
            .verify(PEER_PASS_LABEL, &binding_payload.member_id)
        {
            return Err(PassError::BadSignature);
        }
        if approval_payload.network_id[..] != *expected_network_id
            || binding_payload.network_id[..] != *expected_network_id
        {
            return Err(PassError::NetworkMismatch);
        }
        if approval_payload.member_id != binding_payload.member_id {
            return Err(PassError::MemberMismatch);
        }
        if binding_payload.peer_id[..] != *expected_peer_id {
            return Err(PassError::PeerMismatch);
        }
        let approval = SignedMemberApproval {
            fingerprint: self.approval.fingerprint(),
            envelope: self.approval.clone(),
            payload: approval_payload.clone(),
        };
        Ok(VerifiedPassParts {
            network_id: *approval_payload.network_id,
            member_id: *approval_payload.member_id,
            peer_id: *binding_payload.peer_id,
            approved_by: *approval_payload.approved_by,
            approval,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct RemovedMemberPayload {
    #[n(0)]
    pub network_id: ByteArray<32>,
    #[n(1)]
    pub member_id: ByteArray<32>,
    #[n(2)]
    pub at_record_version: u64,
    #[n(3)]
    pub at_record_fingerprint: ByteArray<32>,
    #[n(4)]
    pub removed_at: i64,
    #[n(5)]
    pub removed_by: ByteArray<32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedRemovedMember {
    envelope: SignedEnvelope,
    payload: RemovedMemberPayload,
    fingerprint: [u8; 32],
}

impl SignedRemovedMember {
    pub fn sign(
        network_id: [u8; 32],
        member_id: [u8; 32],
        at_record: &SignedNetworkRecord,
        removed_at: i64,
        admin: &MemberKey,
    ) -> Result<SignedRemovedMember, MembershipError> {
        let admin_id = admin.public();
        if at_record.network_id() != network_id {
            return Err(MembershipError::new(
                "record does not belong to this network",
            ));
        }
        if !at_record.is_admin(&admin_id) {
            return Err(MembershipError::new("only an admin may remove a member"));
        }
        if at_record.is_admin(&member_id) {
            return Err(MembershipError::new(
                "an admin cannot remove an admin or an owner",
            ));
        }
        let payload = RemovedMemberPayload {
            network_id: ByteArray::from(network_id),
            member_id: ByteArray::from(member_id),
            at_record_version: at_record.version(),
            at_record_fingerprint: ByteArray::from(at_record.fingerprint()),
            removed_at,
            removed_by: ByteArray::from(admin_id),
        };
        let encoded = encode_cbor(&payload);
        let envelope = SignedEnvelope::sign(REMOVED_MEMBER_LABEL, encoded, |msg| admin.sign(msg));
        let fingerprint = envelope.fingerprint();
        Ok(SignedRemovedMember {
            envelope,
            payload,
            fingerprint,
        })
    }

    pub fn from_envelope(envelope: SignedEnvelope) -> Result<SignedRemovedMember, MembershipError> {
        let payload: RemovedMemberPayload =
            decode_strict(&envelope.payload, MAX_SMALL_ENVELOPE_BYTES)?;
        if payload.at_record_version == 0 {
            return Err(MembershipError::new(
                "removed member must reference record version >= 1",
            ));
        }
        if !envelope.verify(REMOVED_MEMBER_LABEL, &payload.removed_by) {
            return Err(MembershipError::new("removed member signature is invalid"));
        }
        let fingerprint = envelope.fingerprint();
        Ok(SignedRemovedMember {
            envelope,
            payload,
            fingerprint,
        })
    }

    pub fn envelope(&self) -> &SignedEnvelope {
        &self.envelope
    }

    pub fn payload(&self) -> &RemovedMemberPayload {
        &self.payload
    }

    pub fn fingerprint(&self) -> [u8; 32] {
        self.fingerprint
    }

    pub fn network_id(&self) -> [u8; 32] {
        *self.payload.network_id
    }

    pub fn member_id(&self) -> [u8; 32] {
        *self.payload.member_id
    }

    pub fn at_record_version(&self) -> u64 {
        self.payload.at_record_version
    }

    pub fn at_record_fingerprint(&self) -> [u8; 32] {
        *self.payload.at_record_fingerprint
    }

    pub fn removed_by(&self) -> [u8; 32] {
        *self.payload.removed_by
    }

    pub fn removed_at(&self) -> i64 {
        self.payload.removed_at
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct AccessRequestPayload {
    #[n(0)]
    pub network_id: ByteArray<32>,
    #[n(1)]
    pub member_id: ByteArray<32>,
    #[n(2)]
    pub requested_at: i64,
    #[n(3)]
    pub note: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedAccessRequest {
    envelope: SignedEnvelope,
    payload: AccessRequestPayload,
    fingerprint: [u8; 32],
}

impl SignedAccessRequest {
    pub fn sign(
        network_id: [u8; 32],
        requested_at: i64,
        note: Option<String>,
        member: &MemberKey,
    ) -> Result<SignedAccessRequest, MembershipError> {
        let note = validate_note(note)?;
        let payload = AccessRequestPayload {
            network_id: ByteArray::from(network_id),
            member_id: ByteArray::from(member.public()),
            requested_at,
            note,
        };
        let encoded = encode_cbor(&payload);
        let envelope = SignedEnvelope::sign(ACCESS_REQUEST_LABEL, encoded, |msg| member.sign(msg));
        let fingerprint = envelope.fingerprint();
        Ok(SignedAccessRequest {
            envelope,
            payload,
            fingerprint,
        })
    }

    pub fn from_envelope(envelope: SignedEnvelope) -> Result<SignedAccessRequest, MembershipError> {
        let payload: AccessRequestPayload =
            decode_strict(&envelope.payload, MAX_SMALL_ENVELOPE_BYTES)?;
        validate_note(payload.note.clone())?;
        if !envelope.verify(ACCESS_REQUEST_LABEL, &payload.member_id) {
            return Err(MembershipError::new("access request signature is invalid"));
        }
        let fingerprint = envelope.fingerprint();
        Ok(SignedAccessRequest {
            envelope,
            payload,
            fingerprint,
        })
    }

    pub fn envelope(&self) -> &SignedEnvelope {
        &self.envelope
    }

    pub fn payload(&self) -> &AccessRequestPayload {
        &self.payload
    }

    pub fn fingerprint(&self) -> [u8; 32] {
        self.fingerprint
    }

    pub fn network_id(&self) -> [u8; 32] {
        *self.payload.network_id
    }

    pub fn member_id(&self) -> [u8; 32] {
        *self.payload.member_id
    }

    pub fn requested_at(&self) -> i64 {
        self.payload.requested_at
    }

    pub fn note(&self) -> Option<&str> {
        self.payload.note.as_deref()
    }
}

pub fn validate_note(note: Option<String>) -> Result<Option<String>, MembershipError> {
    match note {
        None => Ok(None),
        Some(text) => {
            if text.is_empty() {
                return Ok(None);
            }
            if text.chars().count() > MAX_NOTE_CHARS {
                return Err(MembershipError::new(format!(
                    "request note must be at most {MAX_NOTE_CHARS} characters"
                )));
            }
            Ok(Some(text))
        }
    }
}
