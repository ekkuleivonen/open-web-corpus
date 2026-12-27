mod admission;
#[cfg(test)]
mod network_tests;
pub(super) mod updates;

pub(crate) use admission::Admission;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, ensure};
use iroh::{
    EndpointId, SecretKey, Signature,
    endpoint::{Connection, RecvStream, SendStream, Side, WeakConnectionHandle},
};
use owc_keys::{FleetBinding, FleetSecret};
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, watch};

pub(crate) const GOSSIP_ALPN: &[u8] = b"owc/discovery/2";
const REMOVED_PREFIX: &[u8] = b"removed peer ID:";
const BATCH: usize = 32;
const RELAYED_BINDINGS: usize = 1024;

pub(super) fn removal_close_reason(signature: Signature) -> Vec<u8> {
    let mut out = Vec::with_capacity(REMOVED_PREFIX.len() + 128);
    out.extend_from_slice(REMOVED_PREFIX);
    for byte in signature.to_bytes() {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        out.push(HEX[(byte >> 4) as usize]);
        out.push(HEX[(byte & 0x0f) as usize]);
    }
    out
}

fn parse_removal_signature(reason: &[u8]) -> Option<Signature> {
    let hex = reason.strip_prefix(REMOVED_PREFIX)?;
    if hex.len() != 128 {
        return None;
    }
    let nibble = |byte: u8| match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    };
    let mut bytes = [0u8; 64];
    let (pairs, _) = hex.as_chunks::<2>();
    for (slot, pair) in bytes.iter_mut().zip(pairs) {
        *slot = (nibble(pair[0])? << 4) | nibble(pair[1])?;
    }
    Some(Signature::from_bytes(&bytes))
}

pub(super) fn is_removed_close_reason(reason: &[u8]) -> bool {
    reason == b"removed peer ID" || parse_removal_signature(reason).is_some()
}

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
    pub(super) fn new(key: &SecretKey, fleet: &FleetSecret) -> Self {
        let peer = key.public();
        let binding = fleet.bind(peer);
        let signature = key.sign(&message("owc:peer", peer, &binding));
        Self {
            peer,
            binding,
            signature,
        }
    }

    pub(super) fn verify(&self, network: [u8; 32]) -> Result<()> {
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
    fn summary(&self) -> (EndpointId, EndpointId, bool) {
        (
            self.signed.peer,
            self.signed.binding.fleet_id,
            self.removal.is_some(),
        )
    }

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
    bindings: Vec<EndpointId>,
    removals: Vec<EndpointId>,
    received: BTreeMap<EndpointId, tokio::time::Instant>,
    connections: Vec<WeakConnectionHandle>,
    approvals: admission::Approvals,
}

impl State {
    fn missing(
        &self,
        entries: impl Iterator<Item = (EndpointId, EndpointId, bool)>,
        own: EndpointId,
        direct: bool,
    ) -> Result<Vec<EndpointId>> {
        let mut active = self.known.len() - self.removals.len();
        let mut seen = BTreeSet::new();
        let mut missing = Vec::new();
        for (peer, fleet, removed) in entries {
            ensure!(seen.insert(peer), "duplicate peer ID");
            if let Some(known) = self.known.get(&peer) {
                if !removed || known.removal.is_some() || known.signed.binding.fleet_id != fleet {
                    continue;
                }
                active -= 1;
            } else if !removed {
                if !direct && fleet != own && active >= RELAYED_BINDINGS {
                    continue;
                }
                active += 1;
            }
            missing.push(peer);
        }
        Ok(missing)
    }

    fn record(&mut self, entry: FleetUpdate) {
        let peer = entry.signed.peer;
        self.known.insert(peer, entry);
        if entry.removal.is_some() {
            self.removals.push(peer);
        } else {
            self.bindings.push(peer);
        }
    }
}

pub(crate) struct Fleets {
    pub own: SignedFleetBinding,
    secret: FleetSecret,
    disk: Mutex<rusqlite::Connection>,
    state: Mutex<State>,
    pub(super) updates: watch::Sender<()>,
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
                state.record(update);
            }
        }
        let local = state.known.entry(own.peer).or_insert_with(|| own.into());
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
        let peer = conn.remote_id();
        let dialling = conn.side() == Side::Client;
        let reject = |reason: &str| {
            if !dialling {
                tracing::warn!(%peer, reason, "admission rejected");
            }
            anyhow::anyhow!("{reason}")
        };
        if let Some(removal) = self.removal_signature(peer) {
            conn.close(1u8.into(), &removal_close_reason(removal));
            return Err(reject("removed peer ID"));
        }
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
        if proof(!dialling) != blake3::Hash::from(bytes) {
            return Err(reject("not a member of this network"));
        }
        let own = serde_json::to_vec(&self.own)?;
        out.write_all(&(own.len() as u16).to_be_bytes()).await?;
        out.write_all(&own).await?;
        let mut len = [0; 2];
        input.read_exact(&mut len).await?;
        let len = usize::from(u16::from_be_bytes(len));
        if len > 1024 {
            return Err(reject("oversized fleet binding"));
        }
        let mut bytes = vec![0; len];
        input.read_exact(&mut bytes).await?;
        let signed = serde_json::from_slice(&bytes)?;
        if let Some(known) = self.state.lock().unwrap().known.get(&peer) {
            if known.signed != signed {
                return Err(reject("conflicting fleet binding"));
            }
            if let Some(removal) = known.removal {
                conn.close(1u8.into(), &removal_close_reason(removal));
                return Err(reject("removed peer ID"));
            }
            return Ok(());
        }
        let fleets = self.clone();
        tokio::task::spawn_blocking(move || fleets.admit(peer, signed))
            .await?
            .inspect_err(|error| {
                if !dialling {
                    tracing::warn!(%peer, reason = format!("{error:#}"), "admission rejected");
                }
            })
    }

    pub(super) fn accepts_report(&self, signed: &SignedFleetBinding) -> bool {
        self.state
            .lock()
            .unwrap()
            .known
            .get(&signed.peer)
            .is_some_and(|known| known.removal.is_none() && known.signed == *signed)
    }

    pub fn former_peer(&self, peer: EndpointId) -> std::io::Result<owc_store::FormerPeer> {
        let seed = [self.secret.key.to_bytes().as_slice(), peer.as_bytes()].concat();
        let key = SecretKey::from_bytes(&blake3::derive_key("owc former peer v1", &seed));
        let fleet = self.secret.bind(key.public());
        owc_store::FormerPeer::new(key, fleet)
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
        self.removal_signature(peer).is_some()
    }

    pub(super) fn removal_signature(&self, peer: EndpointId) -> Option<Signature> {
        self.state
            .lock()
            .unwrap()
            .known
            .get(&peer)
            .and_then(|e| e.removal)
    }

    pub(super) fn verify_own_removal_close(&self, reason: &[u8]) -> Option<FleetUpdate> {
        if self.removed(self.own.peer) {
            return None;
        }
        let signature = parse_removal_signature(reason)?;
        let entry = FleetUpdate {
            signed: self.own,
            removal: Some(signature),
        };
        entry.verify(self.secret.network_id).ok()?;
        Some(entry)
    }

    fn persist_own_removal(&self, entry: FleetUpdate) -> bool {
        let mut db = self.disk.lock().unwrap();
        if self
            .state
            .lock()
            .unwrap()
            .known
            .get(&self.own.peer)
            .is_some_and(|known| known.removal.is_some())
        {
            return false;
        }
        if let Err(error) = save(&mut db, &[entry]) {
            tracing::warn!(%error, "cannot save peer removal");
            return false;
        }
        let mut state = self.state.lock().unwrap();
        state.record(entry);
        state.approvals.clear_all();
        for handle in state.connections.drain(..) {
            if let Some(conn) = handle.upgrade() {
                conn.close(1u8.into(), b"removed peer ID");
            }
        }
        drop(state);
        drop(db);
        tracing::warn!(peer = %self.own.peer, "this peer was removed from the network");
        self.changed.notify_one();
        self.updates.send_replace(());
        true
    }

    pub(crate) async fn observe_removal_close(self: &Arc<Self>, reason: &[u8]) -> bool {
        let Some(entry) = self.verify_own_removal_close(reason) else {
            return false;
        };
        let fleets = self.clone();
        tokio::task::spawn_blocking(move || fleets.persist_own_removal(entry))
            .await
            .unwrap_or(false)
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
        let missing = {
            let state = self.state.lock().unwrap();
            for entry in entries {
                if let Some(known) = state.known.get(&entry.signed.peer) {
                    ensure!(entry.signed == known.signed, "conflicting fleet binding");
                }
            }
            state.missing(
                entries.iter().map(FleetUpdate::summary),
                self.own.binding.fleet_id,
                direct,
            )?
        };
        let mut updates = Vec::new();
        for &entry in entries {
            if !missing.contains(&entry.signed.peer) {
                continue;
            }
            entry.verify(self.secret.network_id)?;
            updates.push(entry);
        }
        if updates.is_empty() {
            return Ok(());
        }
        save(&mut db, &updates)?;
        let mut state = self.state.lock().unwrap();
        for entry in updates {
            let peer = entry.signed.peer;
            state.record(entry);
            if let Some(removal) = entry.removal {
                let reason = removal_close_reason(removal);
                state.approvals.clear(peer);
                state.connections.retain(|handle| {
                    let Some(conn) = handle.upgrade() else {
                        return false;
                    };
                    if conn.remote_id() != peer
                        && (peer != self.own.peer || conn.alpn() != super::management::ALPN)
                    {
                        return true;
                    }
                    conn.close(1u8.into(), &reason);
                    false
                });
                self.changed.notify_one();
            }
        }
        self.updates.send_replace(());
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

pub fn is_removed_on_disk(dir: &Path, network: [u8; 32], key: &SecretKey) -> bool {
    let Ok(secret) = FleetSecret::load(dir) else {
        return false;
    };
    if secret.network_id != network {
        return false;
    }
    let own = SignedFleetBinding::new(key, &secret);
    let Ok(db) = rusqlite::Connection::open_with_flags(
        dir.join("fleets.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    ) else {
        return false;
    };
    let Ok(data): Result<Vec<u8>, _> = db.query_row(
        "SELECT data FROM fleets WHERE peer = ?",
        [own.peer.as_bytes()],
        |row| row.get(0),
    ) else {
        return false;
    };
    let Ok(update): Result<FleetUpdate, _> = serde_json::from_slice(&data) else {
        return false;
    };
    update.signed == own && update.removal.is_some() && update.verify(network).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_abrupt_restart_keeps_every_relayed_fleet_binding() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let observer = FleetSecret::generate([1; 32]);
        let key = owc_keys::create(dir.path(), &observer)?;
        let fleets = Fleets::open(dir.path(), observer.network_id, &key)?;
        let entries: Vec<_> = (0..9)
            .map(|_| FleetUpdate {
                signed: SignedFleetBinding::new(
                    &SecretKey::generate(),
                    &FleetSecret::generate(observer.network_id),
                ),
                removal: None,
            })
            .collect();
        fleets.learn(&entries, false)?;
        let known = fleets.known_peers();
        assert_eq!(known.len(), 10);
        drop(fleets);
        let restarted = Fleets::open(dir.path(), observer.network_id, &key)?;
        assert_eq!(restarted.known_peers(), known);
        Ok(())
    }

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
        let conflicting = SignedFleetBinding::new(&peer, &observer);
        assert!(fleets.admit(peer.public(), conflicting).is_err());
        assert!(fleets.remove(peer.public()).is_err());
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
        let mut cursor = updates::Cursor::default();
        for batch in updates.chunks(BATCH) {
            fleets.learn(batch, false)?;
            assert!(fleets.next_batch(fleets.own.peer, &mut cursor).len() <= BATCH);
            fleets.learn(batch, false)?;
            assert!(fleets.next_batch(fleets.own.peer, &mut cursor).is_empty());
        }
        assert_eq!(fleets.known_peers().len(), RELAYED_BINDINGS);
        let removed = updates[0].signed;
        let replacement = updates[RELAYED_BINDINGS - 1];
        let batch = [
            FleetUpdate {
                signed: removed,
                removal: Some(other.key.sign(&removed.removal())),
            },
            replacement,
        ];
        let entries = batch.iter().map(FleetUpdate::summary).collect();
        assert_eq!(
            fleets.missing(entries)?,
            [removed.peer, replacement.signed.peer]
        );
        fleets.learn(&batch, false)?;
        assert!(fleets.removed(removed.peer));
        assert_eq!(
            fleets.fleet_id(replacement.signed.peer),
            Some(other.key.public())
        );
        assert!(fleets.next_batch(fleets.own.peer, &mut cursor) == batch);
        let signed = updates[RELAYED_BINDINGS].signed;
        assert_eq!(fleets.fleet_id(signed.peer), None);
        fleets.admit(signed.peer, signed)?;
        assert_eq!(fleets.fleet_id(signed.peer), Some(other.key.public()));
        assert_eq!(fleets.next_batch(fleets.own.peer, &mut cursor).len(), 1);
        let removals = updates[RELAYED_BINDINGS..]
            .iter()
            .map(|update| FleetUpdate {
                removal: Some(other.key.sign(&update.signed.removal())),
                ..*update
            })
            .collect::<Vec<_>>();
        fleets.learn(&removals, false)?;
        assert_eq!(fleets.next_batch(fleets.own.peer, &mut cursor).len(), BATCH);
        fleets.learn(&removals, false)?;
        assert!(fleets.next_batch(fleets.own.peer, &mut cursor).is_empty());
        let restarted = Fleets::open(dir.path(), observer.network_id, &key)?;
        assert_eq!(restarted.removals().len(), BATCH + 1);
        assert!(restarted.admit(signed.peer, signed).is_err());
        Ok(())
    }
}
