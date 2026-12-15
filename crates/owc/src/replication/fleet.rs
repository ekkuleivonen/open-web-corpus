use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use iroh::{
    EndpointAddr, EndpointId, SecretKey, Signature,
    endpoint::{
        AfterHandshakeOutcome, BeforeConnectOutcome, Connection, EndpointHooks, RecvStream,
        SendStream, Side, WeakConnectionHandle,
    },
};
use owc_keys::{FleetBinding, FleetSecret};
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, watch};

use super::protocol::HANDSHAKE;

pub(crate) const GOSSIP_ALPN: &[u8] = b"owc/discovery/1";
const BATCH: usize = 32;
const RELAYED_BINDINGS: usize = 1024;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SignedFleetBinding {
    pub peer: EndpointId,
    pub binding: FleetBinding,
    signature: Signature,
}

fn message(label: &str, peer: EndpointId, binding: &FleetBinding) -> Vec<u8> {
    serde_json::to_vec(&(label, peer, binding)).unwrap()
}

impl SignedFleetBinding {
    fn new(key: &SecretKey, fleet: &FleetSecret) -> Self {
        let peer = key.public();
        let binding = fleet.bind(peer);
        let signature = key.sign(&message("owc:peer", peer, &binding));
        Self {
            peer,
            binding,
            signature,
        }
    }

    fn verify(&self, network: [u8; 32]) -> Result<()> {
        ensure!(self.binding.network_id == network, "wrong network");
        self.binding.verify(self.peer)?;
        self.peer.verify(
            &message("owc:peer", self.peer, &self.binding),
            &self.signature,
        )?;
        Ok(())
    }

    fn removal(&self) -> Vec<u8> {
        message("owc:remove", self.peer, &self.binding)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FleetUpdate {
    pub signed: SignedFleetBinding,
    removal: Option<Signature>,
}

impl From<SignedFleetBinding> for FleetUpdate {
    fn from(signed: SignedFleetBinding) -> Self {
        Self {
            signed,
            removal: None,
        }
    }
}

impl FleetUpdate {
    fn verify(&self, network: [u8; 32]) -> Result<()> {
        self.signed.verify(network)?;
        if let Some(signature) = self.removal {
            self.signed
                .binding
                .fleet_id
                .verify(&self.signed.removal(), &signature)?;
        }
        Ok(())
    }
}

#[derive(Default)]
struct State {
    known: BTreeMap<EndpointId, FleetUpdate>,
    unsaved: BTreeSet<EndpointId>,
    changes: Vec<EndpointId>,
    bindings: usize,
    connections: Vec<WeakConnectionHandle>,
}

pub(crate) struct Fleets {
    pub own: SignedFleetBinding,
    secret: FleetSecret,
    disk: Mutex<rusqlite::Connection>,
    state: Mutex<State>,
    updates: watch::Sender<()>,
    pub changed: Notify,
}

fn save(db: &mut rusqlite::Connection, updates: &[FleetUpdate]) -> Result<()> {
    if !updates.is_empty() {
        let transaction = db.transaction()?;
        {
            let mut insert = transaction.prepare("INSERT OR REPLACE INTO fleets VALUES (?, ?)")?;
            for update in updates {
                insert.execute(rusqlite::params![
                    update.signed.peer.as_bytes(),
                    serde_json::to_vec(update)?
                ])?;
            }
        }
        transaction.commit()?;
    }
    Ok(())
}

impl Fleets {
    #[cfg(test)]
    pub fn fixture(dir: &Path, network: &crate::network::Network, key: &SecretKey) -> Arc<Self> {
        if !dir.join("peer.key").exists() {
            owc_keys::save_private(&dir.join("peer.key"), &key.to_bytes()).unwrap();
            FleetSecret::generate(network.network_id())
                .save(&dir.join(owc_keys::FLEET_KEY))
                .unwrap();
        }
        assert_eq!(owc_keys::load(dir).unwrap().public(), key.public());
        Self::open(dir, network.network_id(), key).unwrap()
    }

    pub fn open(dir: &Path, network: [u8; 32], key: &SecretKey) -> Result<Arc<Self>> {
        let secret = FleetSecret::load(dir)?;
        ensure!(
            secret.network_id == network,
            "fleet secret belongs to another network"
        );
        let own = SignedFleetBinding::new(key, &secret);
        let db = rusqlite::Connection::open(dir.join("fleets.sqlite"))?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS fleets(peer BLOB PRIMARY KEY, data BLOB NOT NULL) WITHOUT ROWID")?;
        let mut state = State::default();
        {
            let mut query = db.prepare("SELECT peer, data FROM fleets")?;
            let mut rows = query.query([])?;
            while let Some(row) = rows.next()? {
                let update: FleetUpdate = serde_json::from_slice(row.get_ref(1)?.as_blob()?)?;
                let peer = update.signed.peer;
                ensure!(peer.as_bytes() == row.get_ref(0)?.as_blob()?);
                update.verify(network)?;
                state.bindings += usize::from(update.removal.is_none());
                state.known.insert(peer, update);
                state.changes.push(peer);
            }
        }
        let local = state.known.entry(own.peer).or_insert_with(|| {
            state.bindings += 1;
            own.into()
        });
        ensure!(local.signed == own, "peer belongs to another fleet");
        Ok(Arc::new(Self {
            own,
            secret,
            disk: Mutex::new(db),
            state: Mutex::new(state),
            updates: watch::Sender::new(()),
            changed: Notify::new(),
        }))
    }

    pub(super) async fn authenticate(
        self: &Arc<Self>,
        conn: &Connection,
        out: &mut SendStream,
        input: &mut RecvStream,
        secret: &[u8; 32],
    ) -> Result<()> {
        ensure!(!self.removed(conn.remote_id()), "removed peer ID");
        let dialling = conn.side() == Side::Client;
        let mut binding = [0; 32];
        conn.export_keying_material(&mut binding, conn.alpn(), b"network membership")
            .map_err(|_| anyhow::anyhow!("missing session binding"))?;
        let proof = |client: bool| {
            let mut mac = blake3::Hasher::new_keyed(secret);
            mac.update(&binding).update(&[u8::from(client)]).finalize()
        };
        out.write_all(proof(dialling).as_bytes()).await?;
        let mut bytes = [0; 32];
        input.read_exact(&mut bytes).await?;
        ensure!(
            proof(!dialling) == blake3::Hash::from(bytes),
            "not a member of this network"
        );
        let own = serde_json::to_vec(&self.own)?;
        out.write_all(&(own.len() as u16).to_be_bytes()).await?;
        out.write_all(&own).await?;
        let mut len = [0; 2];
        input.read_exact(&mut len).await?;
        let len = usize::from(u16::from_be_bytes(len));
        ensure!(len <= 1024, "oversized fleet binding");
        let mut bytes = vec![0; len];
        input.read_exact(&mut bytes).await?;
        let peer = conn.remote_id();
        let signed = serde_json::from_slice(&bytes)?;
        if let Some(known) = self.state.lock().unwrap().known.get(&peer) {
            ensure!(known.signed == signed, "conflicting fleet binding");
            ensure!(known.removal.is_none(), "removed peer ID");
            return Ok(());
        }
        let fleets = self.clone();
        tokio::task::spawn_blocking(move || fleets.admit(peer, signed)).await?
    }

    pub fn fleet_id(&self, peer: EndpointId) -> Option<EndpointId> {
        self.state
            .lock()
            .unwrap()
            .known
            .get(&peer)
            .map(|entry| entry.signed.binding.fleet_id)
    }

    pub(super) fn in_my_fleet(&self, peer: EndpointId) -> bool {
        let state = self.state.lock().unwrap();
        [self.own.peer, peer].iter().all(|id| {
            state.known.get(id).is_some_and(|e| {
                e.removal.is_none() && e.signed.binding.fleet_id == self.own.binding.fleet_id
            })
        })
    }

    pub(super) fn while_member<T>(
        &self,
        peer: EndpointId,
        f: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        let _guard = self.disk.lock().unwrap();
        if !self.in_my_fleet(peer) {
            return Err("Not in this fleet.".into());
        }
        f()
    }

    pub fn removed(&self, peer: EndpointId) -> bool {
        self.state
            .lock()
            .unwrap()
            .known
            .get(&peer)
            .is_some_and(|e| e.removal.is_some())
    }

    pub fn admit(&self, peer: EndpointId, signed: SignedFleetBinding) -> Result<()> {
        ensure!(peer == signed.peer, "wrong peer ID");
        self.learn(&[signed.into()], true)?;
        ensure!(!self.removed(peer), "removed peer ID");
        Ok(())
    }

    pub(super) fn learn(&self, entries: &[FleetUpdate], direct: bool) -> Result<()> {
        ensure!(entries.len() <= BATCH, "too many fleet updates");
        let mut db = self.disk.lock().unwrap();
        let mut updates = Vec::new();
        let mut immediate = Vec::new();
        let mut peers = BTreeSet::new();
        for &entry in entries {
            let peer = entry.signed.peer;
            ensure!(peers.insert(peer), "duplicate peer ID");
            let own = entry.signed.binding.fleet_id == self.own.binding.fleet_id;
            {
                let state = self.state.lock().unwrap();
                if let Some(known) = state.known.get(&peer) {
                    ensure!(entry.signed == known.signed, "conflicting fleet binding");
                    if entry.removal.is_none() || known.removal.is_some() {
                        continue;
                    }
                } else if !direct
                    && !own
                    && entry.removal.is_none()
                    && state.bindings + updates.len() >= RELAYED_BINDINGS
                {
                    continue;
                }
            }
            entry.verify(self.secret.network_id)?;
            if own || entry.removal.is_some() {
                immediate.push(entry);
            }
            updates.push(entry);
        }
        if updates.is_empty() {
            return Ok(());
        }
        save(&mut db, &immediate)?;
        let mut state = self.state.lock().unwrap();
        for entry in updates {
            let peer = entry.signed.peer;
            if state.known.insert(peer, entry).is_some() {
                state.bindings -= 1;
            }
            state.bindings += usize::from(entry.removal.is_none());
            state.changes.push(peer);
            if entry.removal.is_some() {
                state.unsaved.remove(&peer);
                state.connections.retain(|handle| {
                    let Some(conn) = handle.upgrade() else {
                        return false;
                    };
                    if conn.remote_id() != peer
                        && (peer != self.own.peer || conn.alpn() != super::management::ALPN)
                    {
                        return true;
                    }
                    conn.close(1u8.into(), b"removed peer ID");
                    false
                });
                self.changed.notify_one();
            } else if entry.signed.binding.fleet_id != self.own.binding.fleet_id {
                state.unsaved.insert(peer);
            }
        }
        self.updates.send_replace(());
        Ok(())
    }

    pub fn flush(&self) -> Result<()> {
        let mut db = self.disk.lock().unwrap();
        let pending: Vec<_> = {
            let state = self.state.lock().unwrap();
            state.unsaved.iter().map(|id| state.known[id]).collect()
        };
        save(&mut db, &pending)?;
        self.state.lock().unwrap().unsaved.clear();
        Ok(())
    }

    pub fn remove(&self, peer: EndpointId) -> Result<()> {
        let mut entry = *self
            .state
            .lock()
            .unwrap()
            .known
            .get(&peer)
            .context("unknown peer ID")?;
        ensure!(
            entry.signed.binding.fleet_id == self.own.binding.fleet_id,
            "peer belongs to another fleet"
        );
        entry.removal = Some(self.secret.key.sign(&entry.signed.removal()));
        self.learn(&[entry], false)
    }

    fn next_batch(&self, cursor: &mut usize) -> Vec<FleetUpdate> {
        let state = self.state.lock().unwrap();
        let mut batch = BTreeMap::new();
        for peer in state.changes[*cursor..].iter().take(BATCH) {
            batch.insert(peer, state.known[peer]);
            *cursor += 1;
        }
        batch.into_values().collect()
    }

    fn pace() -> tokio::time::Interval {
        let mut interval = tokio::time::interval(Duration::from_millis(250));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        interval
    }

    async fn send(&self, mut out: SendStream) -> Result<()> {
        let mut interval = Self::pace();
        let mut changes = self.updates.subscribe();
        let mut cursor = 0;
        loop {
            let batch = self.next_batch(&mut cursor);
            if batch.is_empty() {
                changes.changed().await?;
            } else {
                interval.tick().await;
                let bytes = serde_json::to_vec(&batch)?;
                out.write_all(&u16::try_from(bytes.len())?.to_be_bytes())
                    .await?;
                out.write_all(&bytes).await?;
            }
        }
    }

    async fn receive(self: &Arc<Self>, mut input: RecvStream) -> Result<()> {
        let mut interval = Self::pace();
        loop {
            let mut len = [0; 2];
            input.read_exact(&mut len).await?;
            interval.tick().await;
            let mut bytes = vec![0; usize::from(u16::from_be_bytes(len))];
            input.read_exact(&mut bytes).await?;
            let fleets = self.clone();
            tokio::task::spawn_blocking(move || {
                let batch: Vec<FleetUpdate> = serde_json::from_slice(&bytes)?;
                fleets.learn(&batch, false)
            })
            .await??;
        }
    }

    #[cfg(test)]
    pub fn removals(&self) -> Vec<FleetUpdate> {
        self.state
            .lock()
            .unwrap()
            .known
            .values()
            .filter(|e| e.removal.is_some())
            .copied()
            .collect()
    }

    pub fn known_peers(&self) -> Vec<(EndpointId, EndpointId, bool)> {
        self.state
            .lock()
            .unwrap()
            .known
            .iter()
            .map(|(&id, entry)| (id, entry.signed.binding.fleet_id, entry.removal.is_some()))
            .collect()
    }
}

pub(crate) struct Admission(pub Arc<Fleets>, pub [u8; 32]);

impl Admission {
    async fn start(&self, conn: &Connection) -> Result<()> {
        let (mut out, mut input) = if conn.side() == Side::Client {
            conn.open_bi().await?
        } else {
            conn.accept_bi().await?
        };
        self.0
            .authenticate(conn, &mut out, &mut input, &self.1)
            .await?;
        let handle = conn.weak_handle();
        let fleets = self.0.clone();
        tokio::spawn(async move {
            let result = tokio::select! {
                result = fleets.send(out) => result,
                result = fleets.receive(input) => result,
            };
            if let Err(error) = result
                && let Some(conn) = handle.upgrade()
                && conn.close_reason().is_none()
            {
                eprintln!("owc: fleet updates stopped: {error}");
                conn.close(1u8.into(), b"fleet updates stopped");
            }
        });
        Ok(())
    }
}

impl std::fmt::Debug for Admission {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Admission")
    }
}

impl EndpointHooks for Admission {
    async fn before_connect(&self, addr: &EndpointAddr, alpn: &[u8]) -> BeforeConnectOutcome {
        if alpn == GOSSIP_ALPN && self.0.removed(addr.id) {
            return BeforeConnectOutcome::Reject;
        }
        BeforeConnectOutcome::Accept
    }

    async fn after_handshake(&self, conn: &Connection) -> AfterHandshakeOutcome {
        {
            let mut state = self.0.state.lock().unwrap();
            if state
                .known
                .get(&conn.remote_id())
                .is_some_and(|e| e.removal.is_some())
            {
                return AfterHandshakeOutcome::Reject {
                    error_code: 1u8.into(),
                    reason: b"removed peer ID".to_vec(),
                };
            }
            state.connections.retain(|c| c.upgrade().is_some());
            state.connections.push(conn.weak_handle());
        }
        if conn.alpn() == GOSSIP_ALPN
            && !matches!(
                tokio::time::timeout(HANDSHAKE, self.start(conn)).await,
                Ok(Ok(()))
            )
        {
            eprintln!(
                "owc: could not verify the network and fleet binding of {}",
                conn.remote_id()
            );
            return AfterHandshakeOutcome::Reject {
                error_code: 1u8.into(),
                reason: b"invalid network or fleet binding".to_vec(),
            };
        }
        AfterHandshakeOutcome::Accept
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fleet_cannot_claim_another_peer_or_remove_it_even_on_first_contact() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let observer = FleetSecret::generate([1; 32]);
        let key = owc_keys::create(dir.path(), &observer)?;
        let fleets = Fleets::open(dir.path(), observer.network_id, &key)?;
        let peer = SecretKey::generate();
        let other = FleetSecret::generate([1; 32]);
        let valid = SignedFleetBinding::new(&peer, &other);
        assert!(fleets.admit(key.public(), valid).is_err());
        let wrong = SignedFleetBinding::new(&peer, &FleetSecret::generate([2; 32]));
        assert!(fleets.admit(peer.public(), wrong).is_err());
        let forged = SignedFleetBinding {
            binding: observer.bind(peer.public()),
            ..valid
        };
        assert!(
            fleets
                .learn(
                    &[FleetUpdate {
                        signed: forged,
                        removal: Some(observer.key.sign(&forged.removal()))
                    }],
                    false
                )
                .is_err()
        );
        let mut altered = valid;
        altered.binding.signature = observer.bind(peer.public()).signature;
        altered.signature = peer.sign(&message("owc:peer", altered.peer, &altered.binding));
        assert!(fleets.admit(peer.public(), altered).is_err());
        assert!(
            fleets
                .learn(
                    &[FleetUpdate {
                        signed: valid,
                        removal: Some(observer.key.sign(&valid.removal()))
                    }],
                    false
                )
                .is_err()
        );
        assert_eq!(fleets.known_peers().len(), 1);
        fleets.admit(peer.public(), valid)?;
        assert!(fleets.remove(peer.public()).is_err());
        fleets.flush()?;
        let restarted = Fleets::open(dir.path(), observer.network_id, &key)?;
        assert_eq!(restarted.fleet_id(peer.public()), Some(other.key.public()));
        Ok(())
    }

    #[test]
    fn relayed_bindings_are_bounded_without_losing_removals_or_direct_contacts() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let observer = FleetSecret::generate([1; 32]);
        let key = owc_keys::create(dir.path(), &observer)?;
        let fleets = Fleets::open(dir.path(), observer.network_id, &key)?;
        let other = FleetSecret::generate([1; 32]);
        let updates = (0..RELAYED_BINDINGS + BATCH)
            .map(|_| FleetUpdate::from(SignedFleetBinding::new(&SecretKey::generate(), &other)))
            .collect::<Vec<_>>();
        assert!(fleets.learn(&updates[..BATCH + 1], false).is_err());
        assert_eq!(fleets.known_peers().len(), 1);
        let mut cursor = 0;
        for batch in updates.chunks(BATCH) {
            fleets.learn(batch, false)?;
            assert!(fleets.next_batch(&mut cursor).len() <= BATCH);
            fleets.learn(batch, false)?;
            assert!(fleets.next_batch(&mut cursor).is_empty());
        }
        assert_eq!(fleets.known_peers().len(), RELAYED_BINDINGS);
        let signed = updates[RELAYED_BINDINGS].signed;
        assert_eq!(fleets.fleet_id(signed.peer), None);
        fleets.admit(signed.peer, signed)?;
        assert_eq!(fleets.fleet_id(signed.peer), Some(other.key.public()));
        assert_eq!(fleets.next_batch(&mut cursor).len(), 1);
        let removals = updates[RELAYED_BINDINGS..]
            .iter()
            .map(|update| FleetUpdate {
                removal: Some(other.key.sign(&update.signed.removal())),
                ..*update
            })
            .collect::<Vec<_>>();
        fleets.learn(&removals, false)?;
        assert_eq!(fleets.next_batch(&mut cursor).len(), BATCH);
        fleets.learn(&removals, false)?;
        assert!(fleets.next_batch(&mut cursor).is_empty());
        let restarted = Fleets::open(dir.path(), observer.network_id, &key)?;
        assert_eq!(restarted.removals().len(), BATCH);
        assert!(restarted.admit(signed.peer, signed).is_err());
        Ok(())
    }
}
