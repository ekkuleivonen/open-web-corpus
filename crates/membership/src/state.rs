use std::collections::{BTreeMap, BTreeSet};

use minicbor::bytes::ByteArray;

use crate::keys::{MemberKey, sha256};
use crate::types::{
    MemberRole, MembershipError, NetworkRecordPayload, NetworkSettings, PassError, PeerPass,
    SignedAccessRequest, SignedMemberApproval, SignedNetworkRecord, SignedRemovedMember,
    VerifiedPassParts,
};

pub const MAX_PENDING_ACCESS_REQUESTS: usize = 1_024;
pub const MAX_MEMBER_LIST: usize = 100_000;
pub const MAX_REMOVED_LIST: usize = 100_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecordChange {
    Settings(NetworkSettings),
    AddAdmin([u8; 32]),
    RemoveAdmin([u8; 32]),
    AddOwner([u8; 32]),
    StepDownOwner,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChainApplyOutcome {
    Unchanged,
    Extended { new_version: u64 },
    Reorganized { diverged_at: u64, new_version: u64 },
}

fn diff_sorted(prev: &[ByteArray<32>], next: &[ByteArray<32>]) -> (Vec<[u8; 32]>, Vec<[u8; 32]>) {
    let prev_set: BTreeSet<[u8; 32]> = prev.iter().map(|id| **id).collect();
    let next_set: BTreeSet<[u8; 32]> = next.iter().map(|id| **id).collect();
    let added = next_set.difference(&prev_set).copied().collect();
    let removed = prev_set.difference(&next_set).copied().collect();
    (added, removed)
}

pub fn validate_transition(
    prev: &SignedNetworkRecord,
    next: &SignedNetworkRecord,
) -> Result<RecordChange, MembershipError> {
    if next.version() != prev.version().saturating_add(1) {
        return Err(MembershipError::new(format!(
            "expected network record version {}, got {}",
            prev.version().saturating_add(1),
            next.version()
        )));
    }
    if next.network_id() != prev.network_id() {
        return Err(MembershipError::new(
            "network record transition changed network_id",
        ));
    }
    if next.payload().prev_fingerprint != Some(ByteArray::from(prev.fingerprint())) {
        return Err(MembershipError::new(
            "network record prev_fingerprint does not match parent",
        ));
    }

    let signer = next.signed_by();
    let settings_changed = next.payload().settings != prev.payload().settings;
    let (admins_added, admins_removed) =
        diff_sorted(&prev.payload().admins, &next.payload().admins);
    let (owners_added, owners_removed) =
        diff_sorted(&prev.payload().owners, &next.payload().owners);
    let (former_added, former_removed) =
        diff_sorted(&prev.payload().former_admins, &next.payload().former_admins);

    if !former_removed.is_empty() {
        return Err(MembershipError::new(
            "former_admins cannot shrink in a network record transition",
        ));
    }

    if settings_changed {
        if !admins_added.is_empty()
            || !admins_removed.is_empty()
            || !owners_added.is_empty()
            || !owners_removed.is_empty()
            || !former_added.is_empty()
        {
            return Err(MembershipError::new(
                "settings change cannot be combined with role changes",
            ));
        }
        if !prev.is_owner(&signer) {
            return Err(MembershipError::new(
                "only an owner may change network settings",
            ));
        }
        if next.payload().settings.list.shift_secs != prev.payload().settings.list.shift_secs {
            return Err(MembershipError::new(
                "how long a shift lasts is set when a network is created",
            ));
        }
        return Ok(RecordChange::Settings(next.payload().settings.clone()));
    }

    if admins_added.len() == 1
        && admins_removed.is_empty()
        && owners_added.is_empty()
        && owners_removed.is_empty()
        && former_added.is_empty()
    {
        if !prev.is_admin(&signer) {
            return Err(MembershipError::new("only an admin may add an admin"));
        }
        return Ok(RecordChange::AddAdmin(admins_added[0]));
    }

    if admins_added.is_empty()
        && admins_removed.len() == 1
        && owners_added.is_empty()
        && owners_removed.is_empty()
    {
        let target = admins_removed[0];
        if !prev.is_owner(&signer) {
            return Err(MembershipError::new("only an owner may remove an admin"));
        }
        if prev.is_owner(&target) {
            return Err(MembershipError::new("nobody may remove an owner"));
        }
        let mut expected_former: BTreeSet<[u8; 32]> =
            prev.payload().former_admins.iter().map(|id| **id).collect();
        expected_former.insert(target);
        let actual_former: BTreeSet<[u8; 32]> =
            next.payload().former_admins.iter().map(|id| **id).collect();
        if actual_former != expected_former {
            return Err(MembershipError::new(
                "removed admin must be recorded in former_admins",
            ));
        }
        return Ok(RecordChange::RemoveAdmin(target));
    }

    if admins_added.is_empty()
        && admins_removed.is_empty()
        && owners_added.len() == 1
        && owners_removed.is_empty()
        && former_added.is_empty()
    {
        let target = owners_added[0];
        if !prev.is_owner(&signer) {
            return Err(MembershipError::new("only an owner may add an owner"));
        }
        if !prev.is_admin(&target) {
            return Err(MembershipError::new(
                "only an existing admin may be made an owner",
            ));
        }
        return Ok(RecordChange::AddOwner(target));
    }

    if admins_added.is_empty()
        && admins_removed.is_empty()
        && owners_added.is_empty()
        && owners_removed.len() == 1
        && former_added.is_empty()
    {
        let target = owners_removed[0];
        if target != signer || !prev.is_owner(&signer) {
            return Err(MembershipError::new(
                "an owner may only step down themselves",
            ));
        }
        return Ok(RecordChange::StepDownOwner);
    }

    Err(MembershipError::new(
        "network record transition must make exactly one valid change",
    ))
}

#[derive(Clone, Debug)]
pub struct NetworkState {
    network_id: [u8; 32],
    trusted_admins: BTreeSet<[u8; 32]>,
    records: BTreeMap<u64, SignedNetworkRecord>,
    approvals: BTreeMap<[u8; 32], SignedMemberApproval>,
    removals: BTreeMap<[u8; 32], SignedRemovedMember>,
    access_requests: BTreeMap<[u8; 32], SignedAccessRequest>,
}

impl NetworkState {
    pub fn from_genesis(
        genesis: SignedNetworkRecord,
        creator_approval: SignedMemberApproval,
    ) -> Result<NetworkState, MembershipError> {
        if genesis.version() != 1 {
            return Err(MembershipError::new("genesis record must have version 1"));
        }
        let network_id = genesis.network_id();
        let trusted_admins = genesis.all_admin_ids();
        let mut records = BTreeMap::new();
        records.insert(1, genesis);
        let mut state = NetworkState {
            network_id,
            trusted_admins,
            records,
            approvals: BTreeMap::new(),
            removals: BTreeMap::new(),
            access_requests: BTreeMap::new(),
        };
        state.add_approval(creator_approval)?;
        Ok(state)
    }

    pub fn from_anchor(
        network_id: [u8; 32],
        trusted_admins: impl IntoIterator<Item = [u8; 32]>,
    ) -> NetworkState {
        NetworkState {
            network_id,
            trusted_admins: trusted_admins.into_iter().collect(),
            records: BTreeMap::new(),
            approvals: BTreeMap::new(),
            removals: BTreeMap::new(),
            access_requests: BTreeMap::new(),
        }
    }

    pub fn network_id(&self) -> [u8; 32] {
        self.network_id
    }

    pub fn trusted_admins(&self) -> &BTreeSet<[u8; 32]> {
        &self.trusted_admins
    }

    pub fn known_admins(&self) -> BTreeSet<[u8; 32]> {
        match self.latest_record() {
            Some(record) => record.all_admin_ids(),
            None => self.trusted_admins.clone(),
        }
    }

    pub fn latest_version(&self) -> u64 {
        self.records.keys().next_back().copied().unwrap_or(0)
    }

    pub fn latest_record(&self) -> Option<&SignedNetworkRecord> {
        self.records.values().next_back()
    }

    pub fn record(&self, version: u64) -> Option<&SignedNetworkRecord> {
        self.records.get(&version)
    }

    pub fn records_from(&self, from_version: u64, max_count: usize) -> Vec<SignedNetworkRecord> {
        self.records
            .range(from_version.max(1)..)
            .take(max_count)
            .map(|(_, record)| record.clone())
            .collect()
    }

    pub fn all_records(&self) -> Vec<SignedNetworkRecord> {
        self.records.values().cloned().collect()
    }

    pub fn approvals(&self) -> &BTreeMap<[u8; 32], SignedMemberApproval> {
        &self.approvals
    }

    pub fn approval(&self, member_id: &[u8; 32]) -> Option<&SignedMemberApproval> {
        self.approvals.get(member_id)
    }

    pub fn approval_answering(
        &self,
        request: &SignedAccessRequest,
    ) -> Option<&SignedMemberApproval> {
        if request.network_id() != self.network_id || self.is_removed(&request.member_id()) {
            return None;
        }
        self.approval(&request.member_id())
    }

    pub fn removals(&self) -> &BTreeMap<[u8; 32], SignedRemovedMember> {
        &self.removals
    }

    pub fn removal(&self, member_id: &[u8; 32]) -> Option<&SignedRemovedMember> {
        self.removals.get(member_id)
    }

    pub fn access_requests(&self) -> &BTreeMap<[u8; 32], SignedAccessRequest> {
        &self.access_requests
    }

    pub fn is_removed(&self, member_id: &[u8; 32]) -> bool {
        self.removals.contains_key(member_id)
            && !self
                .latest_record()
                .is_some_and(|latest| latest.is_admin(member_id))
    }

    pub fn is_approved(&self, member_id: &[u8; 32]) -> bool {
        self.approvals.contains_key(member_id)
    }

    pub fn role_of(&self, member_id: &[u8; 32]) -> MemberRole {
        if self.is_removed(member_id) {
            return MemberRole::Removed;
        }
        if let Some(latest) = self.latest_record() {
            if latest.is_owner(member_id) {
                return MemberRole::Owner;
            }
            if latest.is_admin(member_id) {
                return MemberRole::Admin;
            }
        }
        if self.is_approved(member_id) {
            MemberRole::Member
        } else {
            MemberRole::Pending
        }
    }

    pub fn removed_list_digest(&self) -> [u8; 32] {
        let mut bytes = Vec::with_capacity(self.removals.len() * 64);
        for (member_id, removal) in &self.removals {
            bytes.extend_from_slice(member_id);
            bytes.extend_from_slice(&removal.fingerprint());
        }
        sha256(&bytes)
    }

    pub fn access_request_digest(&self) -> [u8; 32] {
        let mut bytes = Vec::with_capacity(self.access_requests.len() * 64);
        for (member_id, request) in &self.access_requests {
            bytes.extend_from_slice(member_id);
            bytes.extend_from_slice(&request.fingerprint());
        }
        sha256(&bytes)
    }

    pub fn member_list_digest(&self) -> [u8; 32] {
        let mut bytes = Vec::with_capacity(self.approvals.len() * 64);
        for (member_id, approval) in &self.approvals {
            bytes.extend_from_slice(member_id);
            bytes.extend_from_slice(&approval.fingerprint());
        }
        sha256(&bytes)
    }

    pub fn verify_peer_pass(
        &self,
        pass: &PeerPass,
        expected_peer_id: &[u8; 32],
    ) -> Result<VerifiedPassParts, PassError> {
        let parts = pass.verify_binding(&self.network_id, expected_peer_id)?;
        if self.is_removed(&parts.member_id) {
            return Err(PassError::RemovedMember(parts.member_id));
        }
        let known = self.known_admins();
        if !known.contains(&parts.approved_by) {
            return Err(PassError::UnknownAdmin(parts.approved_by));
        }
        Ok(parts)
    }

    pub fn apply_record_chain(
        &mut self,
        incoming: &[SignedNetworkRecord],
    ) -> Result<ChainApplyOutcome, MembershipError> {
        if incoming.is_empty() {
            return Ok(ChainApplyOutcome::Unchanged);
        }

        let first = &incoming[0];
        if first.network_id() != self.network_id {
            return Err(MembershipError::new(
                "incoming network record belongs to a different network",
            ));
        }

        if first.version() == 1 {
            if first.fingerprint() != self.network_id {
                return Err(MembershipError::new(
                    "version 1 record fingerprint does not match network_id",
                ));
            }
        } else {
            let parent_version = first.version() - 1;
            let parent = self.records.get(&parent_version).ok_or_else(|| {
                MembershipError::new(format!(
                    "missing parent network record version {parent_version}"
                ))
            })?;
            validate_transition(parent, first)?;
        }

        for pair in incoming.windows(2) {
            validate_transition(&pair[0], &pair[1])?;
        }

        let mut diverged_at: Option<u64> = None;
        for record in incoming {
            if let Some(existing) = self.records.get(&record.version()) {
                if existing.fingerprint() != record.fingerprint() {
                    diverged_at = Some(record.version());
                    break;
                }
            } else {
                break;
            }
        }

        if let Some(k) = diverged_at {
            let existing = &self.records[&k];
            let candidate = incoming
                .iter()
                .find(|record| record.version() == k)
                .expect("divergent version must exist in incoming chain");
            let parent = self.records.get(&(k.saturating_sub(1)));
            let candidate_not_owner = !parent.is_some_and(|p| p.is_owner(&candidate.signed_by()));
            let existing_not_owner = !parent.is_some_and(|p| p.is_owner(&existing.signed_by()));
            let candidate_key = (
                candidate_not_owner,
                candidate.signed_by(),
                candidate.fingerprint(),
            );
            let existing_key = (
                existing_not_owner,
                existing.signed_by(),
                existing.fingerprint(),
            );
            if candidate_key >= existing_key {
                return Ok(ChainApplyOutcome::Unchanged);
            }
            self.records.split_off(&k);
            for record in incoming {
                if record.version() >= k {
                    self.records.insert(record.version(), record.clone());
                }
            }
            self.reconcile_after_chain_change();
            return Ok(ChainApplyOutcome::Reorganized {
                diverged_at: k,
                new_version: self.latest_version(),
            });
        }

        let prev_latest = self.latest_version();
        let mut added = false;
        for record in incoming {
            if record.version() > prev_latest {
                self.records.insert(record.version(), record.clone());
                added = true;
            }
        }
        if added {
            self.reconcile_after_chain_change();
            Ok(ChainApplyOutcome::Extended {
                new_version: self.latest_version(),
            })
        } else {
            Ok(ChainApplyOutcome::Unchanged)
        }
    }

    fn reconcile_after_chain_change(&mut self) {
        if let Some(latest) = self.latest_record() {
            self.trusted_admins = latest.all_admin_ids();
        }
        let known = self.known_admins();
        self.approvals
            .retain(|_, approval| known.contains(&approval.approved_by()));
        let latest_admins: BTreeSet<[u8; 32]> = self
            .latest_record()
            .map(|latest| latest.payload().admins.iter().map(|id| **id).collect())
            .unwrap_or_default();
        let records = &self.records;
        self.removals.retain(|member_id, removal| {
            !latest_admins.contains(member_id)
                && records
                    .get(&removal.at_record_version())
                    .is_some_and(|record| {
                        record.fingerprint() == removal.at_record_fingerprint()
                            && record.is_admin(&removal.removed_by())
                            && !record.is_admin(&removal.member_id())
                    })
        });
    }

    pub fn add_approval(
        &mut self,
        approval: SignedMemberApproval,
    ) -> Result<bool, MembershipError> {
        if approval.network_id() != self.network_id {
            return Err(MembershipError::new(
                "member approval belongs to a different network",
            ));
        }
        let known = self.known_admins();
        if !known.contains(&approval.approved_by()) {
            return Err(MembershipError::new(
                "member approval was not signed by a known admin or former admin",
            ));
        }
        let member_id = approval.member_id();
        self.access_requests.remove(&member_id);
        if let Some(existing) = self.approvals.get(&member_id) {
            let new_key = (
                approval.approved_at(),
                approval.approved_by(),
                approval.fingerprint(),
            );
            let old_key = (
                existing.approved_at(),
                existing.approved_by(),
                existing.fingerprint(),
            );
            if new_key >= old_key {
                return Ok(false);
            }
        } else if self.approvals.len() >= MAX_MEMBER_LIST {
            return Err(MembershipError::new("member list reached maximum capacity"));
        }
        self.approvals.insert(member_id, approval);
        Ok(true)
    }

    pub fn add_removal(&mut self, removal: SignedRemovedMember) -> Result<bool, MembershipError> {
        if removal.network_id() != self.network_id {
            return Err(MembershipError::new(
                "member removal belongs to a different network",
            ));
        }
        let record = self
            .records
            .get(&removal.at_record_version())
            .ok_or_else(|| {
                MembershipError::new(format!(
                    "missing network record version {} referenced by removal",
                    removal.at_record_version()
                ))
            })?;
        if record.fingerprint() != removal.at_record_fingerprint() {
            return Err(MembershipError::new(
                "member removal references a non-canonical record fingerprint",
            ));
        }
        if !record.is_admin(&removal.removed_by()) {
            return Err(MembershipError::new(
                "member removal signer was not an admin at the referenced record version",
            ));
        }
        if record.is_admin(&removal.member_id())
            || self
                .latest_record()
                .is_some_and(|latest| latest.is_admin(&removal.member_id()))
        {
            return Err(MembershipError::new(
                "an admin cannot remove an admin or an owner",
            ));
        }
        let member_id = removal.member_id();
        self.access_requests.remove(&member_id);
        if let Some(existing) = self.removals.get(&member_id) {
            let new_key = (
                removal.at_record_version(),
                removal.removed_by(),
                removal.fingerprint(),
            );
            let old_key = (
                existing.at_record_version(),
                existing.removed_by(),
                existing.fingerprint(),
            );
            if new_key >= old_key {
                return Ok(false);
            }
        } else if self.removals.len() >= MAX_REMOVED_LIST {
            return Err(MembershipError::new(
                "removed list reached maximum capacity",
            ));
        }
        self.removals.insert(member_id, removal);
        Ok(true)
    }

    pub fn add_access_request(
        &mut self,
        request: SignedAccessRequest,
    ) -> Result<bool, MembershipError> {
        if request.network_id() != self.network_id {
            return Err(MembershipError::new(
                "access request belongs to a different network",
            ));
        }
        let member_id = request.member_id();
        if self.is_approved(&member_id) || self.is_removed(&member_id) {
            return Ok(false);
        }
        if let Some(existing) = self.access_requests.get(&member_id) {
            if request.requested_at() < existing.requested_at()
                || (request.requested_at() == existing.requested_at()
                    && request.fingerprint() >= existing.fingerprint())
            {
                return Ok(false);
            }
        } else if self.access_requests.len() >= MAX_PENDING_ACCESS_REQUESTS {
            return Err(MembershipError::new("pending access request queue is full"));
        }
        self.access_requests.insert(member_id, request);
        Ok(true)
    }

    pub fn build_next_record(
        &self,
        change: RecordChange,
        signer: &MemberKey,
    ) -> Result<SignedNetworkRecord, MembershipError> {
        let prev = self
            .latest_record()
            .ok_or_else(|| MembershipError::new("network record has not been fetched yet"))?;
        let signer_id = signer.public();
        let mut settings = prev.payload().settings.clone();
        let mut admins: BTreeSet<[u8; 32]> = prev.payload().admins.iter().map(|id| **id).collect();
        let mut former_admins: BTreeSet<[u8; 32]> =
            prev.payload().former_admins.iter().map(|id| **id).collect();
        let mut owners: BTreeSet<[u8; 32]> = prev.payload().owners.iter().map(|id| **id).collect();

        match change {
            RecordChange::Settings(new_settings) => {
                if !prev.is_owner(&signer_id) {
                    return Err(MembershipError::new(
                        "only an owner may edit network settings",
                    ));
                }
                if new_settings == settings {
                    return Err(MembershipError::new("network settings are unchanged"));
                }
                settings = new_settings;
            }
            RecordChange::AddAdmin(target) => {
                if !prev.is_admin(&signer_id) {
                    return Err(MembershipError::new("only an admin may make an admin"));
                }
                if self.is_removed(&target) {
                    return Err(MembershipError::new(
                        "cannot make a removed member an admin",
                    ));
                }
                if !self.is_approved(&target) {
                    return Err(MembershipError::new(
                        "target must be an approved member before becoming an admin",
                    ));
                }
                if !admins.insert(target) {
                    return Err(MembershipError::new("member is already an admin"));
                }
            }
            RecordChange::RemoveAdmin(target) => {
                if !prev.is_owner(&signer_id) {
                    return Err(MembershipError::new(
                        "only an owner may take away the admin role",
                    ));
                }
                if owners.contains(&target) {
                    return Err(MembershipError::new("nobody may remove an owner"));
                }
                if !admins.remove(&target) {
                    return Err(MembershipError::new("member is not an admin"));
                }
                former_admins.insert(target);
            }
            RecordChange::AddOwner(target) => {
                if !prev.is_owner(&signer_id) {
                    return Err(MembershipError::new("only an owner may make an owner"));
                }
                if self.is_removed(&target) {
                    return Err(MembershipError::new(
                        "cannot make a removed member an owner",
                    ));
                }
                if !admins.contains(&target) {
                    return Err(MembershipError::new(
                        "target must already be an admin before becoming an owner",
                    ));
                }
                if !owners.insert(target) {
                    return Err(MembershipError::new("member is already an owner"));
                }
            }
            RecordChange::StepDownOwner => {
                if !owners.contains(&signer_id) {
                    return Err(MembershipError::new("only an owner may step down"));
                }
                if owners.len() < 2 {
                    return Err(MembershipError::new(
                        "cannot step down as the last owner; make another admin an owner first",
                    ));
                }
                owners.remove(&signer_id);
            }
        }

        let payload = NetworkRecordPayload {
            version: prev.version().saturating_add(1),
            network_id: Some(ByteArray::from(self.network_id)),
            prev_fingerprint: Some(ByteArray::from(prev.fingerprint())),
            settings,
            admins: admins.into_iter().map(ByteArray::from).collect(),
            former_admins: former_admins.into_iter().map(ByteArray::from).collect(),
            owners: owners.into_iter().map(ByteArray::from).collect(),
            signed_by: ByteArray::from(signer_id),
        };
        let next = SignedNetworkRecord::sign_payload(payload, signer)?;
        validate_transition(prev, &next)?;
        Ok(next)
    }

    pub fn approve_member(
        &mut self,
        member_id: [u8; 32],
        approved_at: i64,
        admin: &MemberKey,
    ) -> Result<SignedMemberApproval, MembershipError> {
        let latest = self
            .latest_record()
            .ok_or_else(|| MembershipError::new("network record has not been fetched yet"))?;
        if !latest.is_admin(&admin.public()) {
            return Err(MembershipError::new("only an admin may approve a member"));
        }
        if self.is_removed(&member_id) {
            return Err(MembershipError::new(
                "cannot approve a member who is on the removed list",
            ));
        }
        let approval = SignedMemberApproval::sign(self.network_id, member_id, approved_at, admin);
        self.add_approval(approval.clone())?;
        Ok(approval)
    }

    pub fn remove_member(
        &mut self,
        member_id: [u8; 32],
        removed_at: i64,
        admin: &MemberKey,
    ) -> Result<SignedRemovedMember, MembershipError> {
        let latest = self
            .latest_record()
            .ok_or_else(|| MembershipError::new("network record has not been fetched yet"))?
            .clone();
        let removal =
            SignedRemovedMember::sign(self.network_id, member_id, &latest, removed_at, admin)?;
        self.add_removal(removal.clone())?;
        Ok(removal)
    }
}
