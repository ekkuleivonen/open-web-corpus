use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::thread;

use minicbor::bytes::{ByteArray, ByteVec};

use crate::announcement::{
    ANNOUNCEMENT_LABEL, AnnouncedHolder, AnnouncedOffer, AnnouncementPayload, Announcements,
    Change, Kept, MAX_ANNOUNCED_ADDR_CHARS, MAX_ANNOUNCED_ADDRS, MAX_ANNOUNCED_HOLDER_ADDRS,
    MAX_ANNOUNCED_HOLDERS, MAX_ANNOUNCEMENT_BYTES, MAX_NUMBER_AHEAD_MILLIS, SignedAnnouncement,
    next_number, unix_millis,
};
use crate::announcement_log::{ANNOUNCEMENTS_LOG, AnnouncementLog};
use crate::keys::{MEMBER_KEY_FILE, MemberKey, PEER_KEY_FILE, PeerKey};
use crate::state::{ChainApplyOutcome, NetworkState, RecordChange, validate_transition};
use crate::storage::{
    create_network, initialize_join, initialize_with_pass, load_membership, save_shared_state,
};
use crate::types::{
    MAX_NOTE_CHARS, MemberRole, NetworkRecordPayload, NetworkSettings, PassError, PeerPass,
    RECORD_LABEL, SignedAccessRequest, SignedEnvelope, SignedMemberApproval, SignedNetworkRecord,
    SignedRemovedMember, decode_strict, encode_cbor,
};

fn genesis_network() -> (MemberKey, PeerKey, NetworkState, PeerPass) {
    let owner = MemberKey::generate().unwrap();
    let peer = PeerKey::generate().unwrap();
    let genesis =
        SignedNetworkRecord::sign_genesis(NetworkSettings::default_for("lab"), &owner).unwrap();
    let network_id = genesis.network_id();
    let approval = SignedMemberApproval::sign(network_id, owner.public(), 100, &owner);
    let pass = PeerPass::sign(&approval, peer.public(), &owner).unwrap();
    let state = NetworkState::from_genesis(genesis, approval).unwrap();
    (owner, peer, state, pass)
}

#[test]
fn peer_and_member_keys_are_created_once_with_0600_even_under_concurrency() {
    let dir = Arc::new(tempfile::tempdir().unwrap());
    let mut handles = Vec::new();
    for _ in 0..8 {
        let dir = Arc::clone(&dir);
        handles.push(thread::spawn(move || {
            let p = PeerKey::load_or_create(dir.path()).unwrap().public();
            let m = MemberKey::load_or_create(dir.path()).unwrap().public();
            (p, m)
        }));
    }
    let results: Vec<([u8; 32], [u8; 32])> =
        handles.into_iter().map(|h| h.join().unwrap()).collect();
    for pair in &results {
        assert_eq!(*pair, results[0]);
    }
    for name in [PEER_KEY_FILE, MEMBER_KEY_FILE] {
        let mode = fs::metadata(dir.path().join(name))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[test]
fn damaged_key_files_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join(PEER_KEY_FILE), [7u8; 31]).unwrap();
    fs::write(dir.path().join(MEMBER_KEY_FILE), [9u8; 33]).unwrap();
    assert!(PeerKey::load_or_create(dir.path()).is_err());
    assert!(MemberKey::load_or_create(dir.path()).is_err());
}

#[test]
fn unknown_cbor_fields_survive_signature_verification_while_duplicate_keys_and_trailing_bytes_fail()
{
    let owner = MemberKey::generate().unwrap();
    let genesis =
        SignedNetworkRecord::sign_genesis(NetworkSettings::default_for("lab"), &owner).unwrap();
    let mut extended_payload = genesis.envelope().payload.to_vec();
    assert_eq!(extended_payload[0], 0xa6);
    extended_payload[0] = 0xa7;
    extended_payload.push(0x18);
    extended_payload.push(99);
    extended_payload.push(0x01);

    let env = SignedEnvelope::sign(RECORD_LABEL, extended_payload.clone(), |msg| {
        owner.sign(msg)
    });
    let parsed = SignedNetworkRecord::from_envelope(env).unwrap();
    assert_eq!(parsed.version(), 1);
    assert_eq!(parsed.payload().settings.name, "lab");

    let mut with_trailing = encode_cbor(parsed.envelope());
    with_trailing.push(0x00);
    assert!(decode_strict::<SignedEnvelope>(&with_trailing, 4096).is_err());

    let dup_map = [0xa2, 0x00, 0x01, 0x00, 0x02];
    assert!(decode_strict::<NetworkRecordPayload>(&dup_map, 4096).is_err());

    let non_canonical_dup_map = [0xa2, 0x00, 0x01, 0x18, 0x00, 0x02];
    assert!(decode_strict::<NetworkRecordPayload>(&non_canonical_dup_map, 4096).is_err());
}

#[test]
fn pass_verification_rejects_wrong_network_wrong_peer_forged_sig_and_unknown_admin() {
    let (_owner_a, peer_a, state_a, pass_a) = genesis_network();
    let (_owner_b, _peer_b, state_b, _pass_b) = genesis_network();
    let other_peer = PeerKey::generate().unwrap();

    assert_eq!(
        state_a
            .verify_peer_pass(&pass_a, &peer_a.public())
            .unwrap()
            .member_id,
        _owner_a.public()
    );
    assert_eq!(
        state_b.verify_peer_pass(&pass_a, &peer_a.public()),
        Err(PassError::NetworkMismatch)
    );
    assert_eq!(
        state_a.verify_peer_pass(&pass_a, &other_peer.public()),
        Err(PassError::PeerMismatch)
    );

    let mut tampered = pass_a.clone();
    tampered.peer_binding.signature[0] ^= 0xff;
    assert_eq!(
        state_a.verify_peer_pass(&tampered, &peer_a.public()),
        Err(PassError::BadSignature)
    );

    let rogue_admin = MemberKey::generate().unwrap();
    let outsider = MemberKey::generate().unwrap();
    let rogue_approval =
        SignedMemberApproval::sign(state_a.network_id(), outsider.public(), 200, &rogue_admin);
    let rogue_pass = PeerPass::sign(&rogue_approval, other_peer.public(), &outsider).unwrap();
    assert_eq!(
        state_a.verify_peer_pass(&rogue_pass, &other_peer.public()),
        Err(PassError::UnknownAdmin(rogue_admin.public()))
    );
}

#[test]
fn role_transition_matrix_enforces_every_authority_rule() {
    let (owner1, _peer1, mut state, _pass1) = genesis_network();
    let alice = MemberKey::generate().unwrap();
    let bob = MemberKey::generate().unwrap();
    let alice_peer = PeerKey::generate().unwrap();

    assert!(
        state
            .build_next_record(RecordChange::AddAdmin(alice.public()), &owner1)
            .is_err()
    );

    let alice_approval = state.approve_member(alice.public(), 200, &owner1).unwrap();
    let _alice_pass = PeerPass::sign(&alice_approval, alice_peer.public(), &alice).unwrap();
    state.approve_member(bob.public(), 201, &owner1).unwrap();

    assert!(
        state
            .build_next_record(
                RecordChange::Settings(NetworkSettings::default_for("hijack")),
                &alice
            )
            .is_err()
    );
    assert!(
        state
            .build_next_record(RecordChange::StepDownOwner, &owner1)
            .is_err()
    );

    let v2 = state
        .build_next_record(RecordChange::AddAdmin(alice.public()), &owner1)
        .unwrap();
    assert_eq!(
        state.apply_record_chain(&[v2]).unwrap(),
        ChainApplyOutcome::Extended { new_version: 2 }
    );

    assert!(
        state
            .build_next_record(
                RecordChange::Settings(NetworkSettings::default_for("admin-edit")),
                &alice
            )
            .is_err()
    );
    assert!(
        state
            .build_next_record(RecordChange::RemoveAdmin(owner1.public()), &alice)
            .is_err()
    );

    let v3 = state
        .build_next_record(RecordChange::AddAdmin(bob.public()), &alice)
        .unwrap();
    state.apply_record_chain(&[v3]).unwrap();

    let v4 = state
        .build_next_record(RecordChange::AddOwner(alice.public()), &owner1)
        .unwrap();
    state.apply_record_chain(&[v4]).unwrap();

    let v5 = state
        .build_next_record(RecordChange::StepDownOwner, &owner1)
        .unwrap();
    state.apply_record_chain(&[v5]).unwrap();
    assert_eq!(state.role_of(&owner1.public()), MemberRole::Admin);
    assert_eq!(state.role_of(&alice.public()), MemberRole::Owner);

    assert!(
        state
            .build_next_record(RecordChange::RemoveAdmin(alice.public()), &alice)
            .is_err()
    );

    let v6 = state
        .build_next_record(RecordChange::RemoveAdmin(bob.public()), &alice)
        .unwrap();
    state.apply_record_chain(&[v6]).unwrap();
    assert!(
        state
            .latest_record()
            .unwrap()
            .is_admin_or_former(&bob.public())
    );
    assert!(!state.latest_record().unwrap().is_admin(&bob.public()));

    let charlie = MemberKey::generate().unwrap();
    let charlie_peer = PeerKey::generate().unwrap();
    let charlie_approval =
        SignedMemberApproval::sign(state.network_id(), charlie.public(), 300, &bob);
    let charlie_pass = PeerPass::sign(&charlie_approval, charlie_peer.public(), &charlie).unwrap();
    assert_eq!(
        state
            .verify_peer_pass(&charlie_pass, &charlie_peer.public())
            .unwrap()
            .member_id,
        charlie.public()
    );

    let v7 = state
        .build_next_record(RecordChange::AddAdmin(bob.public()), &alice)
        .unwrap();
    state.apply_record_chain(&[v7]).unwrap();
    assert!(state.latest_record().unwrap().is_admin(&bob.public()));
}

#[test]
fn mixed_settings_and_role_change_in_one_record_is_rejected() {
    let (owner, _peer, mut state, _pass) = genesis_network();
    let alice = MemberKey::generate().unwrap();
    state.approve_member(alice.public(), 200, &owner).unwrap();
    let prev = state.latest_record().unwrap().clone();
    let mut admins = prev.payload().admins.clone();
    admins.push(ByteArray::from(alice.public()));
    admins.sort_by_key(|a| **a);
    let payload = NetworkRecordPayload {
        version: 2,
        network_id: Some(ByteArray::from(state.network_id())),
        prev_fingerprint: Some(ByteArray::from(prev.fingerprint())),
        settings: NetworkSettings::default_for("smuggled"),
        admins,
        former_admins: prev.payload().former_admins.clone(),
        owners: prev.payload().owners.clone(),
        signed_by: ByteArray::from(owner.public()),
    };
    let forged = SignedNetworkRecord::sign_payload(payload, &owner).unwrap();
    assert!(validate_transition(&prev, &forged).is_err());
}

#[test]
fn removal_persists_after_removing_admin_is_demoted_and_reloaded_from_disk() {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = create_network(dir.path(), NetworkSettings::default_for("lab"), 100).unwrap();
    let owner = loaded.member_key.clone();
    let admin = MemberKey::generate().unwrap();
    let bad = MemberKey::generate().unwrap();
    let bad_peer = PeerKey::generate().unwrap();

    loaded
        .state
        .approve_member(admin.public(), 101, &owner)
        .unwrap();
    let bad_approval = loaded
        .state
        .approve_member(bad.public(), 102, &owner)
        .unwrap();
    let bad_pass = PeerPass::sign(&bad_approval, bad_peer.public(), &bad).unwrap();

    let v2 = loaded
        .state
        .build_next_record(RecordChange::AddAdmin(admin.public()), &owner)
        .unwrap();
    loaded.state.apply_record_chain(&[v2]).unwrap();

    assert!(
        loaded
            .state
            .remove_member(owner.public(), 103, &admin)
            .is_err()
    );
    assert!(
        loaded
            .state
            .remove_member(admin.public(), 103, &owner)
            .is_err()
    );

    let removal = loaded
        .state
        .remove_member(bad.public(), 104, &admin)
        .unwrap();
    assert_eq!(removal.at_record_version(), 2);

    let v3 = loaded
        .state
        .build_next_record(RecordChange::RemoveAdmin(admin.public()), &owner)
        .unwrap();
    loaded.state.apply_record_chain(&[v3]).unwrap();

    assert!(loaded.state.is_removed(&bad.public()));
    assert_eq!(
        loaded.state.verify_peer_pass(&bad_pass, &bad_peer.public()),
        Err(PassError::RemovedMember(bad.public()))
    );
    assert!(
        loaded
            .state
            .build_next_record(RecordChange::AddAdmin(bad.public()), &owner)
            .is_err()
    );

    save_shared_state(dir.path(), &loaded.state).unwrap();
    let reloaded = load_membership(dir.path()).unwrap();
    assert!(reloaded.state.is_removed(&bad.public()));
    assert_eq!(
        reloaded
            .state
            .verify_peer_pass(&bad_pass, &bad_peer.public()),
        Err(PassError::RemovedMember(bad.public()))
    );
}

#[test]
fn competing_forks_converge_identically_including_same_signer_ties() {
    let (owner1, _peer1, mut state_a, _pass1) = genesis_network();
    let mut state_b = state_a.clone();

    let fork_left_v2 = state_a
        .build_next_record(
            RecordChange::Settings(NetworkSettings::default_for("left")),
            &owner1,
        )
        .unwrap();
    let fork_right_v2 = state_b
        .build_next_record(
            RecordChange::Settings(NetworkSettings::default_for("right")),
            &owner1,
        )
        .unwrap();

    state_a
        .apply_record_chain(std::slice::from_ref(&fork_left_v2))
        .unwrap();
    let fork_left_v3 = state_a
        .build_next_record(
            RecordChange::Settings(NetworkSettings::default_for("left-v3")),
            &owner1,
        )
        .unwrap();
    state_a
        .apply_record_chain(std::slice::from_ref(&fork_left_v3))
        .unwrap();

    state_b
        .apply_record_chain(std::slice::from_ref(&fork_right_v2))
        .unwrap();

    let chain_a = state_a.all_records();
    let chain_b = state_b.all_records();
    state_a.apply_record_chain(&chain_b).unwrap();
    state_b.apply_record_chain(&chain_a).unwrap();

    assert_eq!(state_a.all_records(), state_b.all_records());
    let expected_v2 = if (fork_left_v2.signed_by(), fork_left_v2.fingerprint())
        < (fork_right_v2.signed_by(), fork_right_v2.fingerprint())
    {
        fork_left_v2.fingerprint()
    } else {
        fork_right_v2.fingerprint()
    };
    assert_eq!(state_a.record(2).unwrap().fingerprint(), expected_v2);
}

#[test]
fn ordinary_peer_anchored_only_by_network_id_verifies_fetched_chain_and_rejects_forged_genesis() {
    let (owner, _owner_peer, mut state, _owner_pass) = genesis_network();
    let alice = MemberKey::generate().unwrap();
    let bob = MemberKey::generate().unwrap();
    let bob_peer = PeerKey::generate().unwrap();

    state.approve_member(alice.public(), 101, &owner).unwrap();
    let v2 = state
        .build_next_record(RecordChange::AddAdmin(alice.public()), &owner)
        .unwrap();
    state.apply_record_chain(&[v2]).unwrap();
    let bob_approval = state.approve_member(bob.public(), 102, &alice).unwrap();
    let bob_pass = PeerPass::sign(&bob_approval, bob_peer.public(), &bob).unwrap();

    let mut laptop = NetworkState::from_anchor(state.network_id(), [owner.public()]);
    assert_eq!(
        laptop.verify_peer_pass(&bob_pass, &bob_peer.public()),
        Err(PassError::UnknownAdmin(alice.public()))
    );

    let fake_owner = MemberKey::generate().unwrap();
    let fake_v1 =
        SignedNetworkRecord::sign_genesis(NetworkSettings::default_for("fake"), &fake_owner)
            .unwrap();
    assert!(laptop.apply_record_chain(&[fake_v1]).is_err());

    laptop.apply_record_chain(&state.all_records()).unwrap();
    assert_eq!(
        laptop
            .verify_peer_pass(&bob_pass, &bob_peer.public())
            .unwrap()
            .member_id,
        bob.public()
    );
}

#[test]
fn access_request_enforces_280_char_limit_and_persists_join_state() {
    let dir = tempfile::tempdir().unwrap();
    let (_owner, _owner_peer, state, _pass) = genesis_network();
    let member = MemberKey::generate().unwrap();

    let too_long = "x".repeat(MAX_NOTE_CHARS + 1);
    assert!(SignedAccessRequest::sign(state.network_id(), 100, Some(too_long), &member).is_err());

    let ok_note = "a".repeat(MAX_NOTE_CHARS);
    let loaded = initialize_join(
        dir.path(),
        state.network_id(),
        vec!["/ip4/198.51.100.1/udp/4001/quic-v1".to_owned()],
        Some(ok_note.clone()),
        100,
    )
    .unwrap();
    assert!(loaded.pass.is_none());
    let reloaded = load_membership(dir.path()).unwrap();
    let req = SignedAccessRequest::from_envelope(reloaded.trust.pending_request.unwrap()).unwrap();
    assert_eq!(req.note(), Some(ok_note.as_str()));
    assert_eq!(req.member_id(), reloaded.member_key.public());
}

#[test]
fn initialize_with_pass_persists_only_pass_and_trust_without_shared_folder() {
    let dir = tempfile::tempdir().unwrap();
    let (owner, _owner_peer, mut state, _owner_pass) = genesis_network();
    let peer = PeerKey::load_or_create(dir.path()).unwrap();
    let member = MemberKey::generate().unwrap();
    let approval = state.approve_member(member.public(), 105, &owner).unwrap();
    let pass = PeerPass::sign(&approval, peer.public(), &member).unwrap();

    let loaded = initialize_with_pass(
        dir.path(),
        state.network_id(),
        vec![owner.public()],
        vec!["/ip4/198.51.100.1/udp/4001/quic-v1".to_owned()],
        member,
        pass,
    )
    .unwrap();
    assert!(loaded.pass.is_some());
    assert!(!dir.path().join("shared").exists());
    let reloaded = load_membership(dir.path()).unwrap();
    assert_eq!(reloaded.state.latest_version(), 0);
    assert!(reloaded.pass.is_some());
}

#[test]
fn signed_envelope_rejects_tampered_valid_cbor_payload() {
    let owner = MemberKey::generate().unwrap();
    let genesis =
        SignedNetworkRecord::sign_genesis(NetworkSettings::default_for("lab"), &owner).unwrap();
    let mut tampered_payload = genesis.envelope().payload.to_vec();
    let pos = tampered_payload
        .windows(3)
        .position(|window| window == b"lab")
        .unwrap();
    tampered_payload[pos] = b'x';
    let tampered = SignedEnvelope {
        payload: ByteVec::from(tampered_payload),
        signature: genesis.envelope().signature,
    };
    let error = SignedNetworkRecord::from_envelope(tampered).unwrap_err();
    assert!(
        error.to_string().contains("signature"),
        "expected signature error, got {error}"
    );
}

#[test]
fn historical_removal_cannot_remove_promoted_admin_or_owner() {
    let (owner, _owner_peer, mut state, _owner_pass) = genesis_network();
    let rogue_admin = MemberKey::generate().unwrap();
    let promoted = MemberKey::generate().unwrap();
    let promoted_peer = PeerKey::generate().unwrap();

    state
        .approve_member(rogue_admin.public(), 101, &owner)
        .unwrap();
    let promoted_approval = state
        .approve_member(promoted.public(), 102, &owner)
        .unwrap();
    let promoted_pass =
        PeerPass::sign(&promoted_approval, promoted_peer.public(), &promoted).unwrap();

    let v2 = state
        .build_next_record(RecordChange::AddAdmin(rogue_admin.public()), &owner)
        .unwrap();
    state.apply_record_chain(std::slice::from_ref(&v2)).unwrap();

    let v3 = state
        .build_next_record(RecordChange::AddAdmin(promoted.public()), &owner)
        .unwrap();
    state.apply_record_chain(std::slice::from_ref(&v3)).unwrap();

    let v4 = state
        .build_next_record(RecordChange::AddOwner(promoted.public()), &owner)
        .unwrap();
    state.apply_record_chain(std::slice::from_ref(&v4)).unwrap();

    let backdated = SignedRemovedMember::sign(
        state.network_id(),
        promoted.public(),
        &v2,
        500,
        &rogue_admin,
    )
    .unwrap();
    assert!(state.add_removal(backdated).is_err());
    assert!(!state.is_removed(&promoted.public()));
    assert_eq!(state.role_of(&promoted.public()), MemberRole::Owner);
    assert!(
        state
            .verify_peer_pass(&promoted_pass, &promoted_peer.public())
            .is_ok()
    );
}

#[test]
fn signing_network_record_refuses_envelope_over_size_limit() {
    let owner = MemberKey::generate().unwrap();
    let mut settings = NetworkSettings::default_for("lab");
    settings.rules = "r".repeat(16 * 1024);
    let mut state = {
        let genesis = SignedNetworkRecord::sign_genesis(settings, &owner).unwrap();
        let approval = SignedMemberApproval::sign(genesis.network_id(), owner.public(), 1, &owner);
        NetworkState::from_genesis(genesis, approval).unwrap()
    };
    let mut hit_size_limit = false;
    for i in 0..2000u16 {
        let mut id = [0u8; 32];
        id[0..2].copy_from_slice(&i.to_be_bytes());
        id[31] = 1;
        state.approve_member(id, 10 + i as i64, &owner).unwrap();
        match state.build_next_record(RecordChange::AddAdmin(id), &owner) {
            Ok(rec) => {
                state
                    .apply_record_chain(std::slice::from_ref(&rec))
                    .unwrap();
                match state.build_next_record(RecordChange::RemoveAdmin(id), &owner) {
                    Ok(demoted) => {
                        state
                            .apply_record_chain(std::slice::from_ref(&demoted))
                            .unwrap();
                    }
                    Err(error) => {
                        assert!(
                            error.to_string().contains("exceeds"),
                            "expected size-limit error, got: {error}"
                        );
                        hit_size_limit = true;
                        break;
                    }
                }
            }
            Err(error) => {
                assert!(
                    error.to_string().contains("exceeds"),
                    "expected size-limit error, got: {error}"
                );
                hit_size_limit = true;
                break;
            }
        }
    }
    assert!(
        hit_size_limit,
        "expected record size limit to stop growth before exceeding 64 KiB"
    );
}

#[test]
fn owner_signed_fork_beats_non_owner_admin_even_with_larger_member_id() {
    let mut k1 = MemberKey::generate().unwrap();
    let mut k2 = MemberKey::generate().unwrap();
    if k1.public() > k2.public() {
        std::mem::swap(&mut k1, &mut k2);
    }
    let small_admin = k1;
    let large_owner = k2;
    let accomplice = MemberKey::generate().unwrap();

    let genesis =
        SignedNetworkRecord::sign_genesis(NetworkSettings::default_for("lab"), &large_owner)
            .unwrap();
    let owner_approval = SignedMemberApproval::sign(
        genesis.network_id(),
        large_owner.public(),
        100,
        &large_owner,
    );
    let mut base = NetworkState::from_genesis(genesis, owner_approval).unwrap();
    base.approve_member(small_admin.public(), 101, &large_owner)
        .unwrap();
    base.approve_member(accomplice.public(), 102, &large_owner)
        .unwrap();

    let v2 = base
        .build_next_record(RecordChange::AddAdmin(small_admin.public()), &large_owner)
        .unwrap();
    base.apply_record_chain(std::slice::from_ref(&v2)).unwrap();

    let owner_demotes_admin = base
        .build_next_record(
            RecordChange::RemoveAdmin(small_admin.public()),
            &large_owner,
        )
        .unwrap();
    let admin_fork = base
        .build_next_record(RecordChange::AddAdmin(accomplice.public()), &small_admin)
        .unwrap();
    assert!(small_admin.public() < large_owner.public());

    let mut state_owner_first = base.clone();
    state_owner_first
        .apply_record_chain(std::slice::from_ref(&owner_demotes_admin))
        .unwrap();
    assert_eq!(
        state_owner_first
            .apply_record_chain(std::slice::from_ref(&admin_fork))
            .unwrap(),
        ChainApplyOutcome::Unchanged
    );
    assert_eq!(
        state_owner_first.latest_record().unwrap().fingerprint(),
        owner_demotes_admin.fingerprint()
    );

    let mut state_admin_first = base;
    state_admin_first
        .apply_record_chain(std::slice::from_ref(&admin_fork))
        .unwrap();
    assert!(matches!(
        state_admin_first
            .apply_record_chain(std::slice::from_ref(&owner_demotes_admin))
            .unwrap(),
        ChainApplyOutcome::Reorganized {
            diverged_at: 3,
            new_version: 3
        }
    ));
    assert_eq!(
        state_admin_first.latest_record().unwrap().fingerprint(),
        owner_demotes_admin.fingerprint()
    );
}

fn announcement_of(
    state: &NetworkState,
    peer: &PeerKey,
    member: [u8; 32],
    pass: &PeerPass,
    number: u64,
) -> AnnouncementPayload {
    AnnouncementPayload {
        network_id: ByteArray::from(state.network_id()),
        peer_id: ByteArray::from(peer.public()),
        member_id: ByteArray::from(member),
        number,
        reach: "open".to_owned(),
        addrs: vec!["/ip4/30.77.0.5/udp/4001/quic-v1".to_owned()],
        holders: Vec::new(),
        offer: AnnouncedOffer::default(),
        storage_used: 0,
        pass: pass.clone(),
    }
}

#[test]
fn only_a_newer_announcement_signed_by_its_peer_with_a_valid_pass_is_kept() {
    let (owner, peer, mut state, pass) = genesis_network();
    let mut held = Announcements::new(16);

    let first = SignedAnnouncement::sign(
        announcement_of(&state, &peer, owner.public(), &pass, 5),
        &peer,
    )
    .unwrap();
    assert_eq!(held.keep(first.clone(), &state).unwrap(), Kept::Newer);
    assert_eq!(held.keep(first, &state).unwrap(), Kept::NotNewer);
    let older = SignedAnnouncement::sign(
        announcement_of(&state, &peer, owner.public(), &pass, 4),
        &peer,
    )
    .unwrap();
    assert_eq!(held.keep(older, &state).unwrap(), Kept::NotNewer);
    assert_eq!(held.get(&peer.public()).unwrap().number(), 5);

    let mut forged = SignedAnnouncement::sign(
        announcement_of(&state, &peer, owner.public(), &pass, 9),
        &peer,
    )
    .unwrap()
    .envelope()
    .clone();
    let other = PeerKey::generate().unwrap();
    forged.signature = ByteArray::from(other.sign(b"anything"));
    assert!(SignedAnnouncement::from_envelope(forged).is_err());

    let stranger = PeerKey::generate().unwrap();
    let not_its_pass = SignedAnnouncement::sign(
        announcement_of(&state, &stranger, owner.public(), &pass, 1),
        &stranger,
    )
    .unwrap();
    assert!(held.keep(not_its_pass, &state).is_err());

    let other_member = MemberKey::generate().unwrap();
    let wrong_member = SignedAnnouncement::sign(
        announcement_of(&state, &peer, other_member.public(), &pass, 10),
        &peer,
    )
    .unwrap();
    assert!(held.keep(wrong_member, &state).is_err());

    let member = MemberKey::generate().unwrap();
    let member_peer = PeerKey::generate().unwrap();
    let approval = state.approve_member(member.public(), 200, &owner).unwrap();
    state.add_approval(approval.clone()).unwrap();
    let member_pass = PeerPass::sign(&approval, member_peer.public(), &member).unwrap();
    let theirs = SignedAnnouncement::sign(
        announcement_of(&state, &member_peer, member.public(), &member_pass, 1),
        &member_peer,
    )
    .unwrap();
    assert_eq!(held.keep(theirs, &state).unwrap(), Kept::Newer);
    let removal = state.remove_member(member.public(), 300, &owner).unwrap();
    state.add_removal(removal).unwrap();
    assert_eq!(held.forget_member(&member.public()), 1);
    let after_removal = SignedAnnouncement::sign(
        announcement_of(&state, &member_peer, member.public(), &member_pass, 2),
        &member_peer,
    )
    .unwrap();
    assert!(held.keep(after_removal, &state).is_err());
    assert!(held.get(&member_peer.public()).is_none());
}

#[test]
fn an_announcement_too_large_or_past_the_limit_is_not_kept() {
    let (owner, peer, state, pass) = genesis_network();
    let mut payload = announcement_of(&state, &peer, owner.public(), &pass, 1);
    payload.addrs = vec!["x".repeat(MAX_ANNOUNCED_ADDR_CHARS + 1)];
    assert!(SignedAnnouncement::sign(payload.clone(), &peer).is_err());
    let envelope = SignedEnvelope::sign(ANNOUNCEMENT_LABEL, encode_cbor(&payload), |message| {
        peer.sign(message)
    });
    assert!(SignedAnnouncement::from_envelope(envelope).is_err());
    let mut padded = announcement_of(&state, &peer, owner.public(), &pass, 1);
    padded.offer.cores = Some(1);
    let mut bytes = encode_cbor(&padded);
    bytes.resize(MAX_ANNOUNCEMENT_BYTES + 1, 0);
    let envelope = SignedEnvelope::sign(ANNOUNCEMENT_LABEL, bytes, |message| peer.sign(message));
    assert!(SignedAnnouncement::from_envelope(envelope).is_err());

    let mut held = Announcements::new(1);
    let first = SignedAnnouncement::sign(
        announcement_of(&state, &peer, owner.public(), &pass, 1),
        &peer,
    )
    .unwrap();
    held.keep(first, &state).unwrap();
    let second_peer = PeerKey::generate().unwrap();
    let approval = state.approval(&owner.public()).unwrap().clone();
    let second_pass = PeerPass::sign(&approval, second_peer.public(), &owner).unwrap();
    let second = SignedAnnouncement::sign(
        announcement_of(&state, &second_peer, owner.public(), &second_pass, 1),
        &second_peer,
    )
    .unwrap();
    assert!(held.keep(second, &state).is_err());
    let newer_first = SignedAnnouncement::sign(
        announcement_of(&state, &peer, owner.public(), &pass, 2),
        &peer,
    )
    .unwrap();
    assert_eq!(held.keep(newer_first, &state).unwrap(), Kept::Newer);
}

struct Signer {
    owner: MemberKey,
    state: NetworkState,
    approval: SignedMemberApproval,
}

impl Signer {
    fn new() -> Signer {
        let (owner, _, state, _) = genesis_network();
        let approval = state.approval(&owner.public()).unwrap().clone();
        Signer {
            owner,
            state,
            approval,
        }
    }

    fn sign(&self, peer: &PeerKey, number: u64) -> SignedAnnouncement {
        let pass = PeerPass::sign(&self.approval, peer.public(), &self.owner).unwrap();
        SignedAnnouncement::sign(
            announcement_of(&self.state, peer, self.owner.public(), &pass, number),
            peer,
        )
        .unwrap()
    }
}

#[test]
fn the_fingerprint_kept_up_to_date_is_the_one_of_the_same_announcements_held_from_the_start() {
    let signer = Signer::new();
    let [first, second, third] = [0x31, 0x32, 0x33].map(|byte| PeerKey::from_secret([byte; 32]));
    let mut changed = Announcements::new(16);
    for (peer, number) in [(&first, 1), (&second, 1), (&third, 4), (&first, 7)] {
        changed
            .keep(signer.sign(peer, number), &signer.state)
            .unwrap();
    }
    let before = changed.fingerprint();
    changed.forget(&second.public());
    assert_ne!(changed.fingerprint(), before);

    let mut fresh = Announcements::new(16);
    for (peer, number) in [(&third, 4), (&first, 7)] {
        fresh
            .keep(signer.sign(peer, number), &signer.state)
            .unwrap();
    }
    assert_eq!(changed.fingerprint(), fresh.fingerprint());
    let mut fewer = Announcements::new(16);
    fewer.keep(signer.sign(&first, 7), &signer.state).unwrap();
    assert_ne!(fewer.fingerprint(), fresh.fingerprint());
    let mut older = Announcements::new(16);
    for (peer, number) in [(&third, 4), (&first, 6)] {
        older
            .keep(signer.sign(peer, number), &signer.state)
            .unwrap();
    }
    assert_ne!(older.fingerprint(), fresh.fingerprint());
}

fn kept(announcement: &SignedAnnouncement) -> Change {
    Change::Kept {
        peer: announcement.peer_id(),
        number: announcement.number(),
        envelope: announcement.envelope().clone(),
    }
}

fn loaded_numbers(dir: &std::path::Path) -> Vec<([u8; 32], u64)> {
    let mut numbers: Vec<([u8; 32], u64)> = AnnouncementLog::open(dir)
        .unwrap()
        .1
        .into_iter()
        .map(|announcement| (announcement.peer_id(), announcement.number()))
        .collect();
    numbers.sort();
    numbers
}

#[test]
fn the_log_gives_back_the_newest_of_each_announcement_and_none_forgotten_however_often_it_changed()
{
    let dir = tempfile::tempdir().unwrap();
    let signer = Signer::new();
    let [first, second, busy, late] =
        [0x41, 0x42, 0x43, 0x44].map(|byte| PeerKey::from_secret([byte; 32]));
    let mut log = AnnouncementLog::open(dir.path()).unwrap().0;
    log.write(&[
        kept(&signer.sign(&first, 1)),
        kept(&signer.sign(&second, 1)),
        kept(&signer.sign(&first, 2)),
        Change::Forgot(second.public()),
    ])
    .unwrap();
    let busy_announcement = signer.sign(&busy, 9);
    for _ in 0..1_100 {
        log.write(&[kept(&busy_announcement)]).unwrap();
        assert!(log.entries() <= 2 * 2 + 1024 + 1, "{}", log.entries());
    }
    drop(log);
    let mut expected = vec![(first.public(), 2), (busy.public(), 9)];
    expected.sort();
    assert_eq!(loaded_numbers(dir.path()), expected);

    let path = dir.path().join("shared").join(ANNOUNCEMENTS_LOG);
    let mut torn = fs::read(&path).unwrap();
    torn.extend_from_slice(&[0, 0, 1, 0, 0xA2]);
    fs::write(&path, &torn).unwrap();
    let mut log = AnnouncementLog::open(dir.path()).unwrap().0;
    log.write(&[kept(&signer.sign(&late, 3))]).unwrap();
    drop(log);
    expected.push((late.public(), 3));
    expected.sort();
    assert_eq!(loaded_numbers(dir.path()), expected);
}

fn log_frames(dir: &std::path::Path) -> Vec<Vec<u8>> {
    let bytes = fs::read(dir.join("shared").join(ANNOUNCEMENTS_LOG)).unwrap();
    let mut frames = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let length = u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        frames.push(bytes[at + 4..at + 4 + length].to_vec());
        at += 4 + length;
    }
    frames
}

fn damage_last_entry(dir: &std::path::Path) {
    let path = dir.join("shared").join(ANNOUNCEMENTS_LOG);
    let mut bytes = fs::read(&path).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(&path, bytes).unwrap();
}

#[test]
fn what_is_read_back_is_the_valid_announcement_with_the_highest_number_of_each_peer_in_any_order() {
    let dir = tempfile::tempdir().unwrap();
    let signer = Signer::new();
    let [first, second] = [0x45, 0x46].map(|byte| PeerKey::from_secret([byte; 32]));
    let mut log = AnnouncementLog::open(dir.path()).unwrap().0;
    log.write(&[kept(&signer.sign(&first, 1)), kept(&signer.sign(&first, 2))])
        .unwrap();
    log.write(&[kept(&signer.sign(&first, 3))]).unwrap();
    drop(log);
    damage_last_entry(dir.path());
    assert_eq!(loaded_numbers(dir.path()), vec![(first.public(), 2)]);

    let mut log = AnnouncementLog::open(dir.path()).unwrap().0;
    let misfiled = signer.sign(&first, 5);
    log.write(&[
        kept(&signer.sign(&first, 1)),
        Change::Kept {
            peer: second.public(),
            number: 5,
            envelope: misfiled.envelope().clone(),
        },
    ])
    .unwrap();
    drop(log);
    assert_eq!(loaded_numbers(dir.path()), vec![(first.public(), 2)]);
}

#[test]
fn the_log_is_rewritten_with_only_what_checked_out_at_most_once_a_while_and_not_at_start_unless_worth_it()
 {
    let dir = tempfile::tempdir().unwrap();
    let signer = Signer::new();
    let [first, busy] = [0x47, 0x48].map(|byte| PeerKey::from_secret([byte; 32]));
    let mut log = AnnouncementLog::open(dir.path()).unwrap().0;
    log.write(&[kept(&signer.sign(&first, 1))]).unwrap();
    log.write(&[kept(&signer.sign(&first, 2))]).unwrap();
    drop(log);
    damage_last_entry(dir.path());
    let mut log = AnnouncementLog::open(dir.path()).unwrap().0;
    assert_eq!(log.entries(), 2);
    assert_eq!(log_frames(dir.path()).len(), 2);

    let busy_announcement = signer.sign(&busy, 9);
    let mut rewrites = 0;
    let mut before = log.entries();
    for _ in 0..2_200 {
        log.write(&[kept(&busy_announcement)]).unwrap();
        if log.entries() < before {
            rewrites += 1;
            let frames = log_frames(dir.path());
            assert_eq!(frames.len(), 2);
            for bytes in frames {
                let entry: crate::announcement_log::Entry = decode_strict(&bytes, 4096).unwrap();
                SignedAnnouncement::from_envelope(entry.kept.unwrap()).unwrap();
            }
        }
        before = log.entries();
    }
    assert_eq!(rewrites, 1);
    assert!(log.entries() > 2 * 2 + 1024, "{}", log.entries());
    drop(log);
    let mut expected = vec![(first.public(), 1), (busy.public(), 9)];
    expected.sort();
    assert_eq!(loaded_numbers(dir.path()), expected);
}

#[test]
fn the_fingerprint_of_the_announcements_is_not_a_sum_of_one_part_for_each() {
    let signer = Signer::new();
    let [first, second] = [0x49, 0x4A].map(|byte| PeerKey::from_secret([byte; 32]));
    let fingerprint_of = |held: &[(&PeerKey, u64)]| {
        let mut announcements = Announcements::new(16);
        for (peer, number) in held {
            announcements
                .keep(signer.sign(peer, *number), &signer.state)
                .unwrap();
        }
        announcements.fingerprint()
    };
    let add = |left: [u8; 32], right: [u8; 32]| {
        let mut sum = [0u8; 32];
        let mut carry = 0u16;
        for index in (0..32).rev() {
            let total = u16::from(left[index]) + u16::from(right[index]) + carry;
            sum[index] = total as u8;
            carry = total >> 8;
        }
        sum
    };
    let both = fingerprint_of(&[(&first, 1), (&second, 1)]);
    let parts = [
        fingerprint_of(&[]),
        fingerprint_of(&[(&first, 1)]),
        fingerprint_of(&[(&second, 1)]),
    ];
    assert_ne!(add(both, parts[0]), add(parts[1], parts[2]));
}

#[test]
fn the_largest_announcement_an_honest_peer_makes_fits() {
    let (owner, peer, state, pass) = genesis_network();
    let longest = "/ip6/ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff/udp/65535/quic-v1".to_owned();
    let mut open = announcement_of(&state, &peer, owner.public(), &pass, u64::MAX);
    open.reach = "unknown".to_owned();
    open.storage_used = u64::MAX;
    open.offer = AnnouncedOffer {
        storage_bytes: Some(u64::MAX),
        bandwidth_bytes_per_day: Some(u64::MAX),
        cores: Some(u32::MAX),
        memory_bytes: Some(u64::MAX),
        has_browser: true,
        asking_members: u64::MAX,
    };
    let mut lines = open.clone();
    open.addrs = vec![longest.clone(); MAX_ANNOUNCED_ADDRS];
    lines.addrs = Vec::new();
    lines.holders = (0..MAX_ANNOUNCED_HOLDERS)
        .map(|_| AnnouncedHolder {
            peer_id: ByteArray::from([0xFF; 32]),
            addrs: vec![longest.clone(); MAX_ANNOUNCED_HOLDER_ADDRS],
        })
        .collect();
    for payload in [open, lines] {
        SignedAnnouncement::sign(payload, &peer).unwrap();
    }
}

#[test]
fn a_number_far_ahead_of_the_clock_is_refused_and_a_peer_starts_again_from_its_own_clock() {
    let signer = Signer::new();
    let peer = PeerKey::from_secret([0x51; 32]);
    let mut held = Announcements::new(16);
    let far = unix_millis() + MAX_NUMBER_AHEAD_MILLIS + 60_000;
    assert!(held.keep(signer.sign(&peer, far), &signer.state).is_err());
    let near = unix_millis() + MAX_NUMBER_AHEAD_MILLIS - 60_000;
    assert_eq!(
        held.keep(signer.sign(&peer, near), &signer.state).unwrap(),
        Kept::Newer
    );

    let clock = 1_000_000;
    assert_eq!(next_number(None, clock), clock);
    assert_eq!(next_number(Some(clock - 5), clock), clock);
    assert_eq!(next_number(Some(clock + 10), clock), clock + 11);
    assert_eq!(
        next_number(Some(clock + MAX_NUMBER_AHEAD_MILLIS), clock),
        clock
    );
    assert_eq!(next_number(Some(u64::MAX), clock), clock);
}

#[test]
fn an_access_request_is_answered_with_an_approval_only_for_an_approved_member_of_this_network_not_removed()
 {
    let (owner, _, mut state, _) = genesis_network();
    let member = MemberKey::generate().unwrap();
    let asked = |network_id: [u8; 32], member: &MemberKey| {
        SignedAccessRequest::sign(network_id, 1, None, member).unwrap()
    };
    let network_id = state.network_id();
    assert!(
        state
            .approval_answering(&asked(network_id, &member))
            .is_none()
    );
    let approval = state.approve_member(member.public(), 200, &owner).unwrap();
    state.add_approval(approval.clone()).unwrap();
    assert_eq!(
        state.approval_answering(&asked(network_id, &member)),
        Some(&approval)
    );
    assert!(
        state
            .approval_answering(&asked([0x77; 32], &member))
            .is_none()
    );
    let removal = state.remove_member(member.public(), 300, &owner).unwrap();
    state.add_removal(removal).unwrap();
    assert!(
        state
            .approval_answering(&asked(network_id, &member))
            .is_none()
    );
}

#[test]
fn a_rewrite_that_fails_after_the_new_file_took_the_old_name_loses_no_later_save() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let shared = dir.path().join("shared");
    let signer = Signer::new();
    let [busy, late] = [0x49, 0x4A].map(|byte| PeerKey::from_secret([byte; 32]));
    let busy_announcement = signer.sign(&busy, 9);
    let mut log = AnnouncementLog::open(dir.path()).unwrap().0;
    log.write(&vec![kept(&busy_announcement); 1_000]).unwrap();
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o300)).unwrap();
    let failed = log.write(&vec![kept(&busy_announcement); 100]);
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(failed.is_err());
    assert_eq!(log_frames(dir.path()).len(), 1);
    log.write(&[kept(&signer.sign(&late, 3))]).unwrap();
    drop(log);
    let mut expected = vec![(busy.public(), 9), (late.public(), 3)];
    expected.sort();
    assert_eq!(loaded_numbers(dir.path()), expected);
}

#[test]
fn a_lower_number_saved_after_a_higher_one_does_not_replace_it_when_the_log_is_rewritten() {
    let dir = tempfile::tempdir().unwrap();
    let signer = Signer::new();
    let peer = PeerKey::from_secret([0x4B; 32]);
    let late = signer.sign(&peer, 1);
    let mut log = AnnouncementLog::open(dir.path()).unwrap().0;
    log.write(&[kept(&signer.sign(&peer, 2))]).unwrap();
    for _ in 0..1_100 {
        log.write(&[kept(&late)]).unwrap();
    }
    assert!(log.entries() < 1_100);
    drop(log);
    assert_eq!(loaded_numbers(dir.path()), vec![(peer.public(), 2)]);
}

#[test]
fn a_rewrite_that_fails_at_start_keeps_what_was_read_and_is_tried_again_at_the_next_save() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let shared = dir.path().join("shared");
    let signer = Signer::new();
    let [busy, late] = [0x4C, 0x4D].map(|byte| PeerKey::from_secret([byte; 32]));
    let mut log = AnnouncementLog::open(dir.path()).unwrap().0;
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o500)).unwrap();
    let failed = log.write(&vec![kept(&signer.sign(&busy, 9)); 1_100]);
    drop(log);
    let opened = AnnouncementLog::open(dir.path());
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(failed.is_err());
    let (mut log, held) = opened.unwrap();
    assert_eq!(
        held.iter()
            .map(SignedAnnouncement::number)
            .collect::<Vec<_>>(),
        vec![9]
    );
    log.write(&[kept(&signer.sign(&late, 3))]).unwrap();
    assert_eq!(log_frames(dir.path()).len(), 2);
}
