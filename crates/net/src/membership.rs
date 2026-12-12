use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use libp2p::request_response::OutboundRequestId;
use libp2p::swarm::ConnectionId;
use libp2p::{PeerId, identify};
use minicbor::bytes::ByteArray;
use owc_diary::{Diary, Line};
use owc_membership::{
    AnnouncementLog, Announcements, Change, Kept, LIST_FILE, ListMark, MemberKey, MemberRole,
    NetworkState, PeerPass, SHARED_DIR, SignedAccessRequest, SignedAnnouncement, SignedEnvelope,
    SignedMemberApproval, SignedNetworkRecord, SignedRemovedMember, TrustAnchor, atomic_write,
    encode_cbor, save_pass, save_shared_state, save_trust,
};
use tokio::sync::{Notify, oneshot};
use tokio::time::Instant;

use crate::auth::{MAX_HANDSHAKE_RECORDS, PASS_RECORDS_BUDGET_BYTES};
use crate::line::RateWindow;
use crate::state_proto::{
    MAX_ITEMS_PAGE, MAX_RECORDS_PAGE, STATE_ITEMS_BUDGET_BYTES, StateSummary,
};

pub(crate) const AUTH_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) const PASS_REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) const STATE_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const JOIN_POLL_INTERVAL: Duration = Duration::from_secs(2);
pub(crate) const COMPARE_INTERVAL: Duration = Duration::from_secs(15);
pub(crate) const MAX_CONCURRENT_PASS_STREAMS: usize = 32;
pub(crate) const MAX_CONCURRENT_STATE_STREAMS: usize = 16;
pub(crate) const JOIN_RATE_WINDOW: Duration = Duration::from_secs(10);
pub(crate) const MAX_JOINS_PER_IP: usize = 8;
pub(crate) const MAX_GLOBAL_JOINS: usize = 64;
pub(crate) const PASS_RECORDS_RATE_WINDOW: Duration = Duration::from_secs(10);
pub(crate) const MAX_PASS_RECORDS_PER_IP: usize = 16;
pub(crate) const MAX_GLOBAL_PASS_RECORDS: usize = 128;
pub(crate) const STATE_RATE_WINDOW: Duration = Duration::from_secs(10);
pub(crate) const MAX_STATE_REQS_PER_PEER: usize = 32;
pub(crate) const MAX_GLOBAL_STATE_REQS: usize = 256;
pub(crate) const REQUEST_FORWARD_RATE_WINDOW: Duration = Duration::from_secs(10);
pub(crate) const MAX_REQUEST_FORWARDS_PER_PEER: usize = 4;
pub(crate) const MAX_PASS_RETRIES: u8 = 4;
pub(crate) const MAX_JOIN_RECORD_PAGES: u32 = 64;

#[derive(Clone)]
pub struct NetMembershipConfig {
    pub dir: Option<PathBuf>,
    pub member_key: MemberKey,
    pub pass: Option<PeerPass>,
    pub pending_request: Option<SignedAccessRequest>,
    pub seeds: Vec<String>,
    pub state: NetworkState,
    pub fetch_full_state: bool,
}

impl std::fmt::Debug for NetMembershipConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetMembershipConfig")
            .field("dir", &self.dir)
            .field("has_pass", &self.pass.is_some())
            .field("fetch_full_state", &self.fetch_full_state)
            .finish()
    }
}

#[derive(Clone, Debug)]
pub(crate) struct AuthenticatedPeer {
    pub(crate) owc_peer_id: [u8; 32],
    pub(crate) member_id: [u8; 32],
    pub(crate) approved_by: [u8; 32],
    pub(crate) latest_record_version: u64,
    pub(crate) latest_record_fingerprint: Option<[u8; 32]>,
    pub(crate) removed_list_digest: [u8; 32],
}

#[derive(Clone, Debug)]
pub(crate) struct PendingAuth {
    pub(crate) deadline: Instant,
    pub(crate) handshake_sent: bool,
    pub(crate) retries: u8,
}

pub(crate) enum PendingPassOp {
    Handshake {
        peer: PeerId,
        record_pages_sent: u32,
    },
    Join {
        peer: PeerId,
        pages_fetched: u32,
    },
}

pub(crate) struct PendingStateRequest {
    pub(crate) sent: tokio::time::Instant,
    pub(crate) op: PendingStateOp,
    pub(crate) request: crate::state_proto::StateRequest,
    pub(crate) retries: u8,
}

pub(crate) enum PendingStateOp {
    Summary {
        peer: PeerId,
    },
    Records {
        peer: PeerId,
        from_version: u64,
        fallback_from_one: bool,
    },
    Removals {
        peer: PeerId,
    },
    Members {
        peer: PeerId,
    },
    Requests {
        peer: PeerId,
    },
    Numbers {
        peer: PeerId,
        pages: u32,
    },
    Fetch {
        peer: PeerId,
        rest: Vec<[u8; 32]>,
        next: Option<[u8; 32]>,
        pages: u32,
    },
    Neighbour {
        peer: PeerId,
    },
    LetGo,
    Push,
    NoteIds {
        peer: PeerId,
    },
    Notes {
        peer: PeerId,
        rest: Vec<[u8; 32]>,
    },
    Restart {
        peer: PeerId,
    },
    Base {
        peer: PeerId,
        mark: ListMark,
    },
    Fixed {
        peer: PeerId,
        mark: ListMark,
    },
    There {
        waiter: u64,
    },
}

impl PendingStateOp {
    pub(crate) fn is_the_lists(&self) -> bool {
        matches!(
            self,
            PendingStateOp::NoteIds { .. }
                | PendingStateOp::Notes { .. }
                | PendingStateOp::Restart { .. }
                | PendingStateOp::Base { .. }
                | PendingStateOp::Fixed { .. }
                | PendingStateOp::There { .. }
        )
    }

    pub(crate) fn peer(&self) -> Option<PeerId> {
        match self {
            PendingStateOp::Summary { peer }
            | PendingStateOp::Records { peer, .. }
            | PendingStateOp::Removals { peer }
            | PendingStateOp::Members { peer }
            | PendingStateOp::Requests { peer }
            | PendingStateOp::Numbers { peer, .. }
            | PendingStateOp::Fetch { peer, .. }
            | PendingStateOp::Neighbour { peer }
            | PendingStateOp::NoteIds { peer }
            | PendingStateOp::Notes { peer, .. }
            | PendingStateOp::Restart { peer }
            | PendingStateOp::Base { peer, .. }
            | PendingStateOp::Fixed { peer, .. } => Some(*peer),
            PendingStateOp::LetGo | PendingStateOp::Push | PendingStateOp::There { .. } => None,
        }
    }
}

#[derive(Default)]
struct PersistSlots {
    pass: Option<PeerPass>,
    trust: Option<TrustAnchor>,
    shared: Option<NetworkState>,
    lists: Option<Vec<u8>>,
    waiters: Vec<oneshot::Sender<Result<(), String>>>,
    closed: bool,
}

pub(crate) struct PersistHandle {
    shared: Option<Arc<(Mutex<PersistSlots>, Notify)>>,
    task: Option<tokio::task::JoinHandle<()>>,
    announcements: Option<AnnouncementSaver>,
}

const SAVE_PAUSE: Duration = Duration::from_secs(1);

#[derive(Default)]
struct Waiting {
    forgot: bool,
    kept: Option<(u64, SignedEnvelope)>,
}

#[derive(Default)]
pub(crate) struct SaveQueue {
    waiting: HashMap<[u8; 32], Waiting>,
}

impl SaveQueue {
    pub(crate) fn add(&mut self, changes: Vec<Change>) {
        for change in changes {
            match change {
                Change::Kept {
                    peer,
                    number,
                    envelope,
                } => {
                    self.waiting.entry(peer).or_default().kept = Some((number, envelope));
                }
                Change::Forgot(peer) => {
                    self.waiting.insert(
                        peer,
                        Waiting {
                            forgot: true,
                            kept: None,
                        },
                    );
                }
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.waiting.len()
    }

    pub(crate) fn take(&mut self) -> Vec<Change> {
        let mut changes = Vec::new();
        for (peer, waiting) in std::mem::take(&mut self.waiting) {
            if waiting.forgot {
                changes.push(Change::Forgot(peer));
            }
            if let Some((number, envelope)) = waiting.kept {
                changes.push(Change::Kept {
                    peer,
                    number,
                    envelope,
                });
            }
        }
        changes
    }
}

#[derive(Default)]
struct SaverSlots {
    queue: SaveQueue,
    closed: bool,
}

struct AnnouncementSaver {
    shared: Arc<(Mutex<SaverSlots>, Notify)>,
    task: tokio::task::JoinHandle<()>,
}

impl AnnouncementSaver {
    fn start(dir: PathBuf, mut log: Option<AnnouncementLog>, diary: Diary) -> AnnouncementSaver {
        let shared = Arc::new((Mutex::new(SaverSlots::default()), Notify::new()));
        let worker = Arc::clone(&shared);
        let task = tokio::spawn(async move {
            loop {
                let (changes, closed) = {
                    let mut guard = worker.0.lock().unwrap();
                    (guard.queue.take(), guard.closed)
                };
                if changes.is_empty() {
                    if closed {
                        break;
                    }
                    worker.1.notified().await;
                    continue;
                }
                let dir = dir.clone();
                let taken = log.take();
                let (kept_log, outcome) = tokio::task::spawn_blocking(move || {
                    let mut open = match taken {
                        Some(open) => open,
                        None => match AnnouncementLog::open(&dir) {
                            Ok((open, _)) => open,
                            Err(error) => return (None, Err(error)),
                        },
                    };
                    let outcome = open.write(&changes);
                    (Some(open), outcome)
                })
                .await
                .unwrap_or_else(|error| (None, Err(format!("persist task failed: {error}"))));
                log = kept_log;
                if let Err(problem) = outcome {
                    diary.write(Line::new("announcements_not_saved").text("problem", problem));
                }
                let resume = Instant::now() + SAVE_PAUSE;
                while !worker.0.lock().unwrap().closed {
                    tokio::select! {
                        () = tokio::time::sleep_until(resume) => break,
                        () = worker.1.notified() => {}
                    }
                }
            }
        });
        AnnouncementSaver { shared, task }
    }
}

impl PersistHandle {
    pub(crate) fn start(
        dir: Option<PathBuf>,
        diary: Diary,
        log: Option<AnnouncementLog>,
    ) -> PersistHandle {
        let Some(dir) = dir else {
            return PersistHandle {
                shared: None,
                task: None,
                announcements: None,
            };
        };
        let announcements = Some(AnnouncementSaver::start(dir.clone(), log, diary));
        let shared = Arc::new((Mutex::new(PersistSlots::default()), Notify::new()));
        let worker_shared = Arc::clone(&shared);
        let task = tokio::spawn(async move {
            loop {
                let (pass, trust, state, lists, waiters, closed) = {
                    let mut guard = worker_shared.0.lock().unwrap();
                    let pass = guard.pass.take();
                    let trust = guard.trust.take();
                    let state = guard.shared.take();
                    let lists = guard.lists.take();
                    let waiters = std::mem::take(&mut guard.waiters);
                    let closed = guard.closed;
                    (pass, trust, state, lists, waiters, closed)
                };
                if pass.is_none()
                    && trust.is_none()
                    && state.is_none()
                    && lists.is_none()
                    && waiters.is_empty()
                {
                    if closed {
                        break;
                    }
                    worker_shared.1.notified().await;
                    continue;
                }
                let dir = dir.clone();
                let outcome = tokio::task::spawn_blocking(move || -> Result<(), String> {
                    if let Some(pass) = pass {
                        save_pass(&dir, &pass)?;
                    }
                    if let Some(state) = state {
                        save_shared_state(&dir, &state)?;
                    }
                    if let Some(trust) = trust {
                        save_trust(&dir, &trust)?;
                    }
                    if let Some(lists) = lists {
                        let path = dir.join(SHARED_DIR).join(LIST_FILE);
                        atomic_write(&path, &lists, 0o600)
                            .map_err(|error| format!("{}: {error}", path.display()))?;
                    }
                    Ok(())
                })
                .await
                .unwrap_or_else(|error| Err(format!("persist task failed: {error}")));
                for waiter in waiters {
                    let _ = waiter.send(outcome.clone());
                }
            }
        });
        PersistHandle {
            shared: Some(shared),
            task: Some(task),
            announcements,
        }
    }

    pub(crate) fn has_dir(&self) -> bool {
        self.shared.is_some()
    }

    pub(crate) fn persist_shared(&self, state: &NetworkState) {
        if let Some(shared) = &self.shared {
            let mut guard = shared.0.lock().unwrap();
            guard.shared = Some(state.clone());
            shared.1.notify_one();
        }
    }

    pub(crate) fn persist_lists(&self, bytes: Vec<u8>) {
        if let Some(shared) = &self.shared {
            let mut guard = shared.0.lock().unwrap();
            guard.lists = Some(bytes);
            shared.1.notify_one();
        }
    }

    pub(crate) fn persist_lists_checked(
        &self,
        bytes: Vec<u8>,
    ) -> oneshot::Receiver<Result<(), String>> {
        let (tx, rx) = oneshot::channel();
        match &self.shared {
            Some(shared) => {
                let mut guard = shared.0.lock().unwrap();
                guard.lists = Some(bytes);
                guard.waiters.push(tx);
                shared.1.notify_one();
            }
            None => {
                let _ = tx.send(Ok(()));
            }
        }
        rx
    }

    pub(crate) fn persist_announcements(&self, changes: Vec<Change>) {
        if changes.is_empty() {
            return;
        }
        if let Some(saver) = &self.announcements {
            saver.shared.0.lock().unwrap().queue.add(changes);
            saver.shared.1.notify_one();
        }
    }

    pub(crate) fn persist_shared_checked(
        &self,
        state: &NetworkState,
        trust: Option<&TrustAnchor>,
    ) -> oneshot::Receiver<Result<(), String>> {
        let (tx, rx) = oneshot::channel();
        match &self.shared {
            Some(shared) => {
                let mut guard = shared.0.lock().unwrap();
                guard.shared = Some(state.clone());
                if let Some(trust) = trust {
                    guard.trust = Some(trust.clone());
                }
                guard.waiters.push(tx);
                shared.1.notify_one();
            }
            None => {
                let _ = tx.send(Ok(()));
            }
        }
        rx
    }

    pub(crate) fn persist_pass_and_trust(
        &self,
        pass: &PeerPass,
        trust: &TrustAnchor,
        state: &NetworkState,
    ) {
        if let Some(shared) = &self.shared {
            let mut guard = shared.0.lock().unwrap();
            guard.pass = Some(pass.clone());
            guard.trust = Some(trust.clone());
            guard.shared = Some(state.clone());
            shared.1.notify_one();
        }
    }

    pub(crate) fn persist_trust(&self, trust: &TrustAnchor) {
        if let Some(shared) = &self.shared {
            let mut guard = shared.0.lock().unwrap();
            guard.trust = Some(trust.clone());
            shared.1.notify_one();
        }
    }

    pub(crate) async fn shutdown(mut self) {
        if let Some(saver) = self.announcements.take() {
            saver.shared.0.lock().unwrap().closed = true;
            saver.shared.1.notify_one();
            let _ = saver.task.await;
        }
        if let Some(shared) = self.shared.take() {
            {
                let mut guard = shared.0.lock().unwrap();
                guard.closed = true;
            }
            shared.1.notify_one();
        }
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

pub(crate) struct MembershipRuntime {
    pub(crate) member_key: MemberKey,
    pub(crate) pass: Option<PeerPass>,
    pub(crate) pending_request: Option<SignedAccessRequest>,
    pub(crate) seeds: Vec<String>,
    pub(crate) state: NetworkState,
    pub(crate) announcements: Announcements,
    pub(crate) fetch_full_state: bool,
    pub(crate) self_removed: bool,
    pub(crate) authenticated_peers: HashMap<PeerId, AuthenticatedPeer>,
    pub(crate) unauth_peer_conns: HashMap<PeerId, HashMap<ConnectionId, libp2p::Multiaddr>>,
    pub(crate) pending_auth: HashMap<PeerId, PendingAuth>,
    pub(crate) pending_identify: HashMap<ConnectionId, (PeerId, identify::Info)>,
    pub(crate) pending_pass_ops: HashMap<OutboundRequestId, PendingPassOp>,
    pub(crate) pending_state_ops: HashMap<OutboundRequestId, PendingStateRequest>,
    pub(crate) syncing_peers: HashSet<PeerId>,
    pub(crate) sync_waiters: Vec<oneshot::Sender<Result<(), String>>>,
    pub(crate) join_ip_rates: HashMap<IpAddr, RateWindow>,
    pub(crate) global_join_rate: RateWindow,
    pub(crate) pass_records_ip_rates: HashMap<IpAddr, RateWindow>,
    pub(crate) global_pass_records_rate: RateWindow,
    pub(crate) state_peer_rates: HashMap<PeerId, RateWindow>,
    pub(crate) global_state_rate: RateWindow,
    pub(crate) request_forward_rates: HashMap<PeerId, RateWindow>,
}

impl MembershipRuntime {
    pub(crate) fn new(
        config: NetMembershipConfig,
        limit: usize,
        saved: Vec<SignedAnnouncement>,
    ) -> MembershipRuntime {
        let mut announcements = Announcements::new(limit);
        let mut refused = Vec::new();
        for announcement in saved {
            let peer = announcement.peer_id();
            if announcements.keep(announcement, &config.state).is_err() {
                refused.push(peer);
            }
        }
        announcements.take_changes();
        for peer in refused {
            announcements.forget(&peer);
        }
        let local_member_id = config.member_key.public();
        let self_removed = config.state.is_removed(&local_member_id);
        let is_admin = config
            .state
            .latest_record()
            .is_some_and(|record| record.is_admin(&local_member_id));
        MembershipRuntime {
            member_key: config.member_key,
            pass: config.pass,
            pending_request: config.pending_request,
            seeds: config.seeds,
            state: config.state,
            announcements,
            fetch_full_state: config.fetch_full_state || is_admin,
            self_removed,
            authenticated_peers: HashMap::new(),
            unauth_peer_conns: HashMap::new(),
            pending_auth: HashMap::new(),
            pending_identify: HashMap::new(),
            pending_pass_ops: HashMap::new(),
            pending_state_ops: HashMap::new(),
            syncing_peers: HashSet::new(),
            sync_waiters: Vec::new(),
            join_ip_rates: HashMap::new(),
            global_join_rate: RateWindow::new(JOIN_RATE_WINDOW, MAX_GLOBAL_JOINS),
            pass_records_ip_rates: HashMap::new(),
            global_pass_records_rate: RateWindow::new(
                PASS_RECORDS_RATE_WINDOW,
                MAX_GLOBAL_PASS_RECORDS,
            ),
            state_peer_rates: HashMap::new(),
            global_state_rate: RateWindow::new(STATE_RATE_WINDOW, MAX_GLOBAL_STATE_REQS),
            request_forward_rates: HashMap::new(),
        }
    }

    pub(crate) fn local_member_id(&self) -> [u8; 32] {
        self.member_key.public()
    }

    pub(crate) fn is_local_admin(&self) -> bool {
        let id = self.local_member_id();
        self.state
            .latest_record()
            .is_some_and(|record| record.is_admin(&id))
    }

    pub(crate) fn is_member_admin(&self, member_id: &[u8; 32]) -> bool {
        self.state
            .latest_record()
            .is_some_and(|record| record.is_admin(member_id))
    }

    pub(crate) fn latest_record_fingerprint(&self) -> Option<[u8; 32]> {
        self.state
            .latest_record()
            .map(|record| record.fingerprint())
    }

    pub(crate) fn local_role(&self) -> MemberRole {
        if self.self_removed || self.state.is_removed(&self.local_member_id()) {
            return MemberRole::Removed;
        }
        if self.pass.is_none() {
            return MemberRole::Pending;
        }
        let role = self.state.role_of(&self.local_member_id());
        if role == MemberRole::Pending {
            MemberRole::Member
        } else {
            role
        }
    }

    pub(crate) fn trust_anchor(&self) -> TrustAnchor {
        TrustAnchor {
            network_id: ByteArray::from(self.state.network_id()),
            trusted_admins: self
                .state
                .known_admins()
                .into_iter()
                .map(ByteArray::from)
                .collect(),
            seeds: self.seeds.clone(),
            pending_request: self
                .pending_request
                .as_ref()
                .map(|req| req.envelope().clone()),
        }
    }

    pub(crate) fn summary(&self) -> StateSummary {
        StateSummary {
            latest_record_version: self.state.latest_version(),
            member_list_digest: ByteArray::from(self.state.member_list_digest()),
            removed_list_digest: ByteArray::from(self.state.removed_list_digest()),
            member_count: self.state.approvals().len() as u64,
            removed_count: self.state.removals().len() as u64,
            request_digest: ByteArray::from(self.state.access_request_digest()),
            latest_record_fingerprint: self.latest_record_fingerprint().map(ByteArray::from),
            announcement_fingerprint: ByteArray::from(self.announcements.fingerprint()),
            announcement_count: self.announcements.len() as u64,
            notes_fingerprint: ByteArray::from([0; 32]),
            list: None,
            restart_number: 0,
            restart_fingerprint: None,
            fixed: Vec::new(),
            list_made: 0,
        }
    }

    pub(crate) fn handshake_records_from(&self, from_version: u64) -> (Vec<SignedEnvelope>, bool) {
        self.page_records_budgeted(
            from_version,
            MAX_HANDSHAKE_RECORDS,
            PASS_RECORDS_BUDGET_BYTES,
        )
    }

    pub(crate) fn page_records(
        &self,
        from_version: u64,
        limit: u32,
    ) -> (Vec<SignedEnvelope>, bool) {
        let cap = (limit as usize).clamp(1, MAX_RECORDS_PAGE);
        self.page_records_budgeted(from_version, cap, STATE_ITEMS_BUDGET_BYTES)
    }

    fn page_records_budgeted(
        &self,
        from_version: u64,
        max_items: usize,
        max_bytes: usize,
    ) -> (Vec<SignedEnvelope>, bool) {
        let candidates = self.state.records_from(from_version, max_items + 1);
        let mut out = Vec::new();
        let mut used_bytes = 0usize;
        let mut has_more = false;
        for record in candidates {
            if out.len() >= max_items {
                has_more = true;
                break;
            }
            let env = record.envelope().clone();
            let item_bytes = encode_cbor(&env).len() + 8;
            if !out.is_empty() && used_bytes + item_bytes > max_bytes {
                has_more = true;
                break;
            }
            used_bytes += item_bytes;
            out.push(env);
        }
        (out, has_more)
    }

    pub(crate) fn page_map<V, F>(
        map: &BTreeMap<[u8; 32], V>,
        after: Option<[u8; 32]>,
        limit: u32,
        to_env: F,
    ) -> (Vec<SignedEnvelope>, bool)
    where
        F: Fn(&V) -> SignedEnvelope,
    {
        let cap = (limit as usize).clamp(1, MAX_ITEMS_PAGE);
        let iter: Box<dyn Iterator<Item = (&[u8; 32], &V)>> = match after {
            Some(key) => {
                Box::new(map.range((std::ops::Bound::Excluded(key), std::ops::Bound::Unbounded)))
            }
            None => Box::new(map.iter()),
        };
        let mut items = Vec::new();
        let mut used_bytes = 0usize;
        let mut has_more = false;
        for (_, value) in iter.take(cap + 1) {
            if items.len() >= cap {
                has_more = true;
                break;
            }
            let env = to_env(value);
            let item_bytes = encode_cbor(&env).len() + 8;
            if !items.is_empty() && used_bytes + item_bytes > STATE_ITEMS_BUDGET_BYTES {
                has_more = true;
                break;
            }
            used_bytes += item_bytes;
            items.push(env);
        }
        (items, has_more)
    }

    pub(crate) fn allow_join(&mut self, ip: Option<IpAddr>, now: Instant) -> bool {
        if !self.global_join_rate.allow(now) {
            return false;
        }
        if let Some(ip) = ip {
            let window = self
                .join_ip_rates
                .entry(ip)
                .or_insert_with(|| RateWindow::new(JOIN_RATE_WINDOW, MAX_JOINS_PER_IP));
            if !window.allow(now) {
                return false;
            }
        }
        true
    }

    pub(crate) fn allow_pass_records(&mut self, ip: Option<IpAddr>, now: Instant) -> bool {
        if !self.global_pass_records_rate.allow(now) {
            return false;
        }
        if let Some(ip) = ip {
            let window = self.pass_records_ip_rates.entry(ip).or_insert_with(|| {
                RateWindow::new(PASS_RECORDS_RATE_WINDOW, MAX_PASS_RECORDS_PER_IP)
            });
            if !window.allow(now) {
                return false;
            }
        }
        true
    }

    pub(crate) fn allow_state_request(&mut self, peer: PeerId, now: Instant) -> bool {
        if !self.global_state_rate.allow(now) {
            return false;
        }
        let window = self
            .state_peer_rates
            .entry(peer)
            .or_insert_with(|| RateWindow::new(STATE_RATE_WINDOW, MAX_STATE_REQS_PER_PEER));
        window.allow(now)
    }

    pub(crate) fn allow_request_forward(&mut self, peer: PeerId, now: Instant) -> bool {
        let window = self.request_forward_rates.entry(peer).or_insert_with(|| {
            RateWindow::new(REQUEST_FORWARD_RATE_WINDOW, MAX_REQUEST_FORWARDS_PER_PEER)
        });
        window.allow(now)
    }

    pub(crate) fn apply_record_envelopes(
        &mut self,
        envelopes: &[SignedEnvelope],
    ) -> Result<bool, String> {
        if envelopes.is_empty() {
            return Ok(false);
        }
        let mut decoded = Vec::with_capacity(envelopes.len());
        for env in envelopes {
            decoded
                .push(SignedNetworkRecord::from_envelope(env.clone()).map_err(|e| e.to_string())?);
        }
        let outcome = self
            .state
            .apply_record_chain(&decoded)
            .map_err(|e| e.to_string())?;
        Ok(!matches!(
            outcome,
            owc_membership::ChainApplyOutcome::Unchanged
        ))
    }

    pub(crate) fn apply_approval_envelopes(
        &mut self,
        envelopes: &[SignedEnvelope],
    ) -> (Vec<SignedMemberApproval>, usize) {
        let mut added = Vec::new();
        let mut rejected = 0;
        for env in envelopes {
            let Ok(approval) = SignedMemberApproval::from_envelope(env.clone()) else {
                rejected += 1;
                continue;
            };
            match self.state.add_approval(approval.clone()) {
                Ok(true) => added.push(approval),
                Ok(false) => {}
                Err(_) => rejected += 1,
            }
        }
        (added, rejected)
    }

    pub(crate) fn apply_removal_envelopes(
        &mut self,
        envelopes: &[SignedEnvelope],
    ) -> (Vec<SignedRemovedMember>, usize) {
        let mut added = Vec::new();
        let mut rejected = 0;
        for env in envelopes {
            let Ok(removal) = SignedRemovedMember::from_envelope(env.clone()) else {
                rejected += 1;
                continue;
            };
            match self.state.add_removal(removal.clone()) {
                Ok(true) => {
                    self.announcements.forget_member(&removal.member_id());
                    added.push(removal);
                }
                Ok(false) => {}
                Err(_) => rejected += 1,
            }
        }
        (added, rejected)
    }

    pub(crate) fn apply_request_envelopes(
        &mut self,
        envelopes: &[SignedEnvelope],
    ) -> (Vec<SignedAccessRequest>, usize) {
        let mut added = Vec::new();
        let mut rejected = 0;
        for env in envelopes {
            let Ok(request) = SignedAccessRequest::from_envelope(env.clone()) else {
                rejected += 1;
                continue;
            };
            match self.state.add_access_request(request.clone()) {
                Ok(true) => added.push(request),
                Ok(false) => {}
                Err(_) => rejected += 1,
            }
        }
        (added, rejected)
    }

    pub(crate) fn is_admins_peer(&self, peer: &PeerId) -> bool {
        self.authenticated_peers
            .get(peer)
            .is_some_and(|auth| self.is_member_admin(&auth.member_id))
    }

    pub(crate) fn requests_differ(&self, theirs: &StateSummary, peer: &PeerId) -> bool {
        self.is_local_admin()
            && self.is_admins_peer(peer)
            && theirs.request_digest[..] != self.state.access_request_digest()
    }

    pub(crate) fn keep_announcements(
        &mut self,
        envelopes: &[SignedEnvelope],
    ) -> (Vec<SignedEnvelope>, usize) {
        let mut newer = Vec::new();
        let mut refused = 0;
        for envelope in envelopes {
            let kept = SignedAnnouncement::from_envelope(envelope.clone())
                .and_then(|announcement| self.announcements.keep(announcement, &self.state));
            match kept {
                Ok(Kept::Newer) => newer.push(envelope.clone()),
                Ok(Kept::NotNewer) => {}
                Err(_) => refused += 1,
            }
        }
        (newer, refused)
    }

    pub(crate) fn resolve_sync_waiters(&mut self) {
        if self.syncing_peers.is_empty() {
            for waiter in self.sync_waiters.drain(..) {
                let _ = waiter.send(Ok(()));
            }
        }
    }

    pub(crate) fn fail_sync_waiters(&mut self, error: String) {
        if self.syncing_peers.is_empty() {
            for waiter in self.sync_waiters.drain(..) {
                let _ = waiter.send(Err(error.clone()));
            }
        }
    }
}
