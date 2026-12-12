use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::Path;

use minicbor::bytes::ByteArray;
use minicbor::{Decode, Encode};

use crate::keys::{MemberKey, PeerKey, atomic_write};
use crate::list::Members;
use crate::lists::Lists;
use crate::state::NetworkState;
use crate::types::{
    ListSettings, MAX_SMALL_ENVELOPE_BYTES, MembershipError, NetworkSettings, PeerPass,
    SignedAccessRequest, SignedEnvelope, SignedMemberApproval, SignedNetworkRecord,
    SignedRemovedMember, decode_strict, encode_cbor,
};

pub const TRUST_FILE: &str = "trust.cbor";
pub const PASS_FILE: &str = "pass.cbor";
pub const SHARED_DIR: &str = "shared";
pub const RECORDS_FILE: &str = "records.cbor";
pub const MEMBERS_FILE: &str = "members.cbor";
pub const REMOVALS_FILE: &str = "removals.cbor";
pub const REQUESTS_FILE: &str = "requests.cbor";
pub const LIST_FILE: &str = "list.cbor";
const INIT_LOCK_FILE: &str = "membership.lock";

const MAX_STATE_FILE_BYTES: usize = 64 * 1024 * 1024;
const MAX_TRUST_FILE_BYTES: usize = 256 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct TrustAnchor {
    #[n(0)]
    pub network_id: ByteArray<32>,
    #[n(1)]
    pub trusted_admins: Vec<ByteArray<32>>,
    #[n(2)]
    pub seeds: Vec<String>,
    #[n(3)]
    pub pending_request: Option<SignedEnvelope>,
}

impl TrustAnchor {
    pub fn network_id(&self) -> [u8; 32] {
        *self.network_id
    }

    pub fn admin_ids(&self) -> Vec<[u8; 32]> {
        self.trusted_admins.iter().map(|id| **id).collect()
    }
}

pub struct LoadedMembership {
    pub peer_key: PeerKey,
    pub member_key: MemberKey,
    pub trust: TrustAnchor,
    pub pass: Option<PeerPass>,
    pub state: NetworkState,
}

fn acquire_init_lock(dir: &Path) -> io::Result<File> {
    fs::create_dir_all(dir)?;
    let path = dir.join(INIT_LOCK_FILE);
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)?;
    file.lock()?;
    Ok(file)
}

pub fn has_membership(dir: &Path) -> bool {
    dir.join(TRUST_FILE).exists()
}

pub fn create_network(
    dir: &Path,
    settings: NetworkSettings,
    created_at: i64,
) -> Result<LoadedMembership, String> {
    let _lock = acquire_init_lock(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    if dir.join(TRUST_FILE).exists() {
        return Err(format!("network already exists in {}", dir.display()));
    }
    let peer_key =
        PeerKey::load_or_create(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let member_key =
        MemberKey::load_or_create(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let genesis =
        SignedNetworkRecord::sign_genesis(settings, &member_key).map_err(|e| e.to_string())?;
    let network_id = genesis.network_id();
    let creator_approval =
        SignedMemberApproval::sign(network_id, member_key.public(), created_at, &member_key);
    let pass = PeerPass::sign(&creator_approval, peer_key.public(), &member_key)
        .map_err(|e| e.to_string())?;
    let state = NetworkState::from_genesis(genesis, creator_approval).map_err(|e| e.to_string())?;
    let trust = TrustAnchor {
        network_id: ByteArray::from(network_id),
        trusted_admins: state
            .trusted_admins()
            .iter()
            .copied()
            .map(ByteArray::from)
            .collect(),
        seeds: Vec::new(),
        pending_request: None,
    };
    let shift = state
        .latest_record()
        .map(|record| {
            record
                .payload()
                .settings
                .list
                .shift_at(created_at.max(0) as u64)
        })
        .unwrap_or_default();
    let lists = Lists::first(peer_key.public(), member_key.public(), shift);
    save_pass(dir, &pass)?;
    save_shared_state(dir, &state)?;
    save_lists(dir, &lists)?;
    save_trust(dir, &trust)?;
    Ok(LoadedMembership {
        peer_key,
        member_key,
        trust,
        pass: Some(pass),
        state,
    })
}

pub fn initialize_join(
    dir: &Path,
    network_id: [u8; 32],
    seeds: Vec<String>,
    note: Option<String>,
    requested_at: i64,
) -> Result<LoadedMembership, String> {
    let _lock = acquire_init_lock(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    if dir.join(TRUST_FILE).exists() {
        return Err(format!("network already initialized in {}", dir.display()));
    }
    let peer_key =
        PeerKey::load_or_create(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let member_key =
        MemberKey::load_or_create(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let request = SignedAccessRequest::sign(network_id, requested_at, note, &member_key)
        .map_err(|e| e.to_string())?;
    let trust = TrustAnchor {
        network_id: ByteArray::from(network_id),
        trusted_admins: Vec::new(),
        seeds,
        pending_request: Some(request.envelope().clone()),
    };
    save_trust(dir, &trust)?;
    let state = NetworkState::from_anchor(network_id, []);
    Ok(LoadedMembership {
        peer_key,
        member_key,
        trust,
        pass: None,
        state,
    })
}

#[cfg(test)]
pub(crate) fn initialize_with_pass(
    dir: &Path,
    network_id: [u8; 32],
    trusted_admins: Vec<[u8; 32]>,
    seeds: Vec<String>,
    member_key: MemberKey,
    pass: PeerPass,
) -> Result<LoadedMembership, String> {
    let _lock = acquire_init_lock(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    if dir.join(TRUST_FILE).exists() {
        return Err(format!("network already initialized in {}", dir.display()));
    }
    let peer_key =
        PeerKey::load_or_create(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let mut state = NetworkState::from_anchor(network_id, trusted_admins.iter().copied());
    state
        .verify_peer_pass(&pass, &peer_key.public())
        .map_err(|e| e.to_string())?;
    let parts = pass
        .verify_binding(&network_id, &peer_key.public())
        .map_err(|e| e.to_string())?;
    if parts.member_id != member_key.public() {
        return Err("membership pass does not match member key".to_owned());
    }
    atomic_write(&dir.join("member.key"), &member_key.secret(), 0o600)
        .map_err(|error| format!("{}: {error}", dir.display()))?;
    let _ = state.add_approval(parts.approval);
    let trust = TrustAnchor {
        network_id: ByteArray::from(network_id),
        trusted_admins: trusted_admins.into_iter().map(ByteArray::from).collect(),
        seeds,
        pending_request: None,
    };
    save_pass(dir, &pass)?;
    save_trust(dir, &trust)?;
    Ok(LoadedMembership {
        peer_key,
        member_key,
        trust,
        pass: Some(pass),
        state,
    })
}

pub fn load_membership(dir: &Path) -> Result<LoadedMembership, String> {
    let peer_key = PeerKey::load(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let member_key = MemberKey::load(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let trust = load_trust(dir)?;
    let pass = load_pass_optional(dir)?;
    let mut state = NetworkState::from_anchor(trust.network_id(), trust.admin_ids());

    let shared_dir = dir.join(SHARED_DIR);
    if shared_dir.exists() {
        let records = load_envelopes(&shared_dir.join(RECORDS_FILE))?;
        if !records.is_empty() {
            let mut decoded = Vec::with_capacity(records.len());
            for env in records {
                decoded.push(SignedNetworkRecord::from_envelope(env).map_err(|e| e.to_string())?);
            }
            state
                .apply_record_chain(&decoded)
                .map_err(|e| e.to_string())?;
        }
        let approvals = load_envelopes(&shared_dir.join(MEMBERS_FILE))?;
        for env in approvals {
            let approval = SignedMemberApproval::from_envelope(env).map_err(|e| e.to_string())?;
            let _ = state.add_approval(approval);
        }
        let removals = load_envelopes(&shared_dir.join(REMOVALS_FILE))?;
        for env in removals {
            let removal = SignedRemovedMember::from_envelope(env).map_err(|e| e.to_string())?;
            let _ = state.add_removal(removal);
        }
        let requests = load_envelopes(&shared_dir.join(REQUESTS_FILE))?;
        for env in requests {
            let request = SignedAccessRequest::from_envelope(env).map_err(|e| e.to_string())?;
            let _ = state.add_access_request(request);
        }
    }

    if let Some(ref pass) = pass {
        let parts = pass
            .verify_binding(&trust.network_id(), &peer_key.public())
            .map_err(|e| e.to_string())?;
        if parts.member_id != member_key.public() {
            return Err("stored membership pass does not match member.key".to_owned());
        }
    }

    Ok(LoadedMembership {
        peer_key,
        member_key,
        trust,
        pass,
        state,
    })
}

pub fn save_trust(dir: &Path, trust: &TrustAnchor) -> Result<(), String> {
    let path = dir.join(TRUST_FILE);
    let bytes = encode_cbor(trust);
    if bytes.len() > MAX_TRUST_FILE_BYTES {
        return Err(format!(
            "{}: trust anchor exceeds {MAX_TRUST_FILE_BYTES} bytes",
            path.display()
        ));
    }
    atomic_write(&path, &bytes, 0o600).map_err(|error| format!("{}: {error}", path.display()))
}

pub fn load_trust(dir: &Path) -> Result<TrustAnchor, String> {
    let path = dir.join(TRUST_FILE);
    let bytes = fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    decode_strict(&bytes, MAX_TRUST_FILE_BYTES)
        .map_err(|error| format!("{}: {error}", path.display()))
}

pub fn save_pass(dir: &Path, pass: &PeerPass) -> Result<(), String> {
    let path = dir.join(PASS_FILE);
    atomic_write(&path, &encode_cbor(pass), 0o600)
        .map_err(|error| format!("{}: {error}", path.display()))
}

pub fn load_pass_optional(dir: &Path) -> Result<Option<PeerPass>, String> {
    let path = dir.join(PASS_FILE);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    let pass = decode_strict(&bytes, MAX_SMALL_ENVELOPE_BYTES * 2)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(Some(pass))
}

pub fn save_shared_state(dir: &Path, state: &NetworkState) -> Result<(), String> {
    let shared_dir = dir.join(SHARED_DIR);
    fs::create_dir_all(&shared_dir)
        .map_err(|error| format!("{}: {error}", shared_dir.display()))?;

    let records: Vec<SignedEnvelope> = state
        .all_records()
        .into_iter()
        .map(|r| r.envelope().clone())
        .collect();
    save_envelopes(&shared_dir.join(RECORDS_FILE), &records)?;

    let members: Vec<SignedEnvelope> = state
        .approvals()
        .values()
        .map(|a| a.envelope().clone())
        .collect();
    save_envelopes(&shared_dir.join(MEMBERS_FILE), &members)?;

    let removals: Vec<SignedEnvelope> = state
        .removals()
        .values()
        .map(|r| r.envelope().clone())
        .collect();
    save_envelopes(&shared_dir.join(REMOVALS_FILE), &removals)?;

    let requests: Vec<SignedEnvelope> = state
        .access_requests()
        .values()
        .map(|r| r.envelope().clone())
        .collect();
    save_envelopes(&shared_dir.join(REQUESTS_FILE), &requests)?;

    Ok(())
}

fn save_envelopes(path: &Path, envelopes: &[SignedEnvelope]) -> Result<(), String> {
    let bytes = encode_cbor(&envelopes);
    if bytes.len() > MAX_STATE_FILE_BYTES {
        return Err(format!(
            "{}: shared state file exceeds {MAX_STATE_FILE_BYTES} bytes",
            path.display()
        ));
    }
    atomic_write(path, &bytes, 0o600).map_err(|error| format!("{}: {error}", path.display()))
}

fn load_envelopes(path: &Path) -> Result<Vec<SignedEnvelope>, String> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    let envelopes: Vec<SignedEnvelope> = decode_strict(&bytes, MAX_STATE_FILE_BYTES)
        .map_err(|error: MembershipError| format!("{}: {error}", path.display()))?;
    Ok(envelopes)
}

pub fn save_lists(dir: &Path, lists: &Lists) -> Result<(), String> {
    let shared_dir = dir.join(SHARED_DIR);
    fs::create_dir_all(&shared_dir)
        .map_err(|error| format!("{}: {error}", shared_dir.display()))?;
    let path = shared_dir.join(LIST_FILE);
    atomic_write(&path, &lists.to_bytes(), 0o600)
        .map_err(|error| format!("{}: {error}", path.display()))
}

pub fn load_lists(
    dir: &Path,
    now: u64,
    state: &NetworkState,
    settings: &ListSettings,
    members: &dyn Members,
) -> Result<Lists, String> {
    let path = dir.join(SHARED_DIR).join(LIST_FILE);
    match fs::read(&path) {
        Ok(bytes) => Lists::from_bytes(&bytes, now, state, settings, members)
            .map_err(|error| format!("{}: {error}", path.display())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Lists::default()),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}
