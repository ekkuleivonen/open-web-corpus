mod admission;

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
use tokio::sync::Notify;

pub(crate) const GOSSIP_ALPN: &[u8] = b"owc/discovery/2";
const MAX_BATCH: usize = 256;
const RELAYED_BINDINGS: usize = 1024;
const FLEET_SUMMARY_DOMAIN: &[u8] = b"owc:fleet-summary:v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SignedFleetBinding {
    pub peer: EndpointId,
    pub binding: FleetBinding,
    signature: Signature,
}

fn message(label: &str, peer: EndpointId, binding: &FleetBinding) -> Vec<u8> {
    serde_json::to_vec(&(label, peer, binding)).unwrap()
}

impl SignedFleetBinding {
    pub(crate) fn new(key: &SecretKey, fleet: &FleetSecret) -> Self {
        let peer = key.public();
        let binding = fleet.bind(peer);
        let signature = key.sign(&message("owc:peer", peer, &binding));
        Self {
            peer,
            binding,
            signature,
        }
    }

    pub(crate) fn verify(&self, network: [u8; 32]) -> Result<()> {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FleetUpdate {
    pub signed: SignedFleetBinding,
    pub removal: Option<Signature>,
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
    pub(crate) fn verify(&self, network: [u8; 32]) -> Result<()> {
        self.signed.verify(network)?;
        if let Some(signature) = self.removal {
            self.signed
                .binding
                .fleet_id
                .verify(&self.signed.removal(), &signature)?;
        }
        Ok(())
    }

    pub(crate) fn encode(&self) -> Vec<u8> {
        let removal = self
            .removal
            .map(|sig| minicbor::bytes::ByteArray::from(sig.to_bytes()));
        minicbor::to_vec((
            minicbor::bytes::ByteArray::from(*self.signed.peer.as_bytes()),
            minicbor::bytes::ByteArray::from(self.signed.binding.network_id),
            minicbor::bytes::ByteArray::from(*self.signed.binding.fleet_id.as_bytes()),
            minicbor::bytes::ByteArray::from(self.signed.binding.signature.to_bytes()),
            minicbor::bytes::ByteArray::from(self.signed.signature.to_bytes()),
            removal,
        ))
        .expect("encoding fleet update cannot fail")
    }

    pub(crate) fn decode(bytes: &[u8]) -> Result<Self> {
        ensure!(bytes.len() <= 384, "oversized fleet update");
        type Wire = (
            minicbor::bytes::ByteArray<32>,
            minicbor::bytes::ByteArray<32>,
            minicbor::bytes::ByteArray<32>,
            minicbor::bytes::ByteArray<64>,
            minicbor::bytes::ByteArray<64>,
            Option<minicbor::bytes::ByteArray<64>>,
        );
        let (peer, network_id, fleet_id, binding_sig, peer_sig, removal): Wire =
            minicbor::decode(bytes)?;
        Ok(Self {
            signed: SignedFleetBinding {
                peer: EndpointId::from_bytes(&peer)?,
                binding: FleetBinding {
                    network_id: *network_id,
                    fleet_id: EndpointId::from_bytes(&fleet_id)?,
                    signature: Signature::from_bytes(&binding_sig),
                },
                signature: Signature::from_bytes(&peer_sig),
            },
            removal: removal.map(|s| Signature::from_bytes(&s)),
        })
    }
}

#[derive(Default)]
struct State {
    known: BTreeMap<EndpointId, FleetUpdate>,
    unsaved: BTreeSet<EndpointId>,
    authenticated: BTreeSet<EndpointId>,
    connections: Vec<WeakConnectionHandle>,
}

impl State {
    fn active_count(&self) -> usize {
        self.known.values().filter(|u| u.removal.is_none()).count()
    }
}

pub(crate) struct Fleets {
    pub own: SignedFleetBinding,
    secret: FleetSecret,
    disk: Mutex<rusqlite::Connection>,
    state: Mutex<State>,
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
    pub fn open(dir: &Path, network: [u8; 32], key: &SecretKey) -> Result<Arc<Self>> {
        let secret = FleetSecret::load(dir)?;
        ensure!(
            secret.network_id == network,
            "fleet secret belongs to another network"
        );
        let own = SignedFleetBinding::new(key, &secret);
        let db = rusqlite::Connection::open(dir.join("fleets.sqlite"))?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS fleets(peer BLOB PRIMARY KEY, data BLOB NOT NULL) WITHOUT ROWID",
        )?;
        let mut state = State::default();
        {
            let mut query = db.prepare("SELECT peer, data FROM fleets")?;
            let mut rows = query.query([])?;
            while let Some(row) = rows.next()? {
                let update: FleetUpdate = serde_json::from_slice(row.get_ref(1)?.as_blob()?)?;
                let peer = update.signed.peer;
                ensure!(peer.as_bytes() == row.get_ref(0)?.as_blob()?);
                update.verify(network)?;
                state.known.insert(peer, update);
            }
        }
        let local = state.known.entry(own.peer).or_insert_with(|| own.into());
        ensure!(local.signed == own, "peer belongs to another fleet");
        Ok(Arc::new(Self {
            own,
            secret,
            disk: Mutex::new(db),
            state: Mutex::new(state),
            changed: Notify::new(),
        }))
    }

    pub(crate) async fn authenticate(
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
        {
            let mut state = self.state.lock().unwrap();
            if let Some(known) = state.known.get(&peer) {
                ensure!(known.signed == signed, "conflicting fleet binding");
                ensure!(known.removal.is_none(), "removed peer ID");
                state.authenticated.insert(peer);
                return Ok(());
            }
        }
        let fleets = self.clone();
        tokio::task::spawn_blocking(move || fleets.admit(peer, signed)).await??;
        self.state.lock().unwrap().authenticated.insert(peer);
        Ok(())
    }

    pub fn has_authenticated(&self, peer: EndpointId) -> bool {
        let state = self.state.lock().unwrap();
        state.authenticated.contains(&peer)
            && state.known.get(&peer).is_some_and(|e| e.removal.is_none())
    }

    pub fn is_admitted(&self, peer: EndpointId) -> bool {
        self.state
            .lock()
            .unwrap()
            .known
            .get(&peer)
            .is_some_and(|e| e.removal.is_none())
    }

    pub fn fleet_id(&self, peer: EndpointId) -> Option<EndpointId> {
        self.state
            .lock()
            .unwrap()
            .known
            .get(&peer)
            .map(|entry| entry.signed.binding.fleet_id)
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

    pub fn learn(&self, entries: &[FleetUpdate], direct: bool) -> Result<bool> {
        ensure!(entries.len() <= MAX_BATCH, "too many fleet updates");
        let mut db = self.disk.lock().unwrap();
        let mut updates = Vec::new();
        let mut immediate = Vec::new();
        {
            let state = self.state.lock().unwrap();
            let mut active = state.active_count();
            let mut seen = BTreeSet::new();
            for &entry in entries {
                let peer = entry.signed.peer;
                ensure!(seen.insert(peer), "duplicate peer ID");
                if let Some(known) = state.known.get(&peer) {
                    ensure!(entry.signed == known.signed, "conflicting fleet binding");
                    if entry.removal.is_none() || known.removal.is_some() {
                        continue;
                    }
                    active = active.saturating_sub(1);
                } else if entry.removal.is_none() {
                    if !direct
                        && entry.signed.binding.fleet_id != self.own.binding.fleet_id
                        && active >= RELAYED_BINDINGS
                    {
                        continue;
                    }
                    active += 1;
                }
                entry.verify(self.secret.network_id)?;
                let own = entry.signed.binding.fleet_id == self.own.binding.fleet_id;
                if own || direct || entry.removal.is_some() {
                    immediate.push(entry);
                }
                updates.push(entry);
            }
        }
        if updates.is_empty() {
            return Ok(false);
        }
        save(&mut db, &immediate)?;
        let mut state = self.state.lock().unwrap();
        for entry in updates {
            let peer = entry.signed.peer;
            state.known.insert(peer, entry);
            if entry.removal.is_some() {
                state.unsaved.remove(&peer);
                state.authenticated.remove(&peer);
                state.connections.retain(|handle| {
                    let Some(conn) = handle.upgrade() else {
                        return false;
                    };
                    if conn.remote_id() != peer {
                        return true;
                    }
                    conn.close(1u8.into(), b"removed peer ID");
                    false
                });
                self.changed.notify_one();
            } else if !direct && entry.signed.binding.fleet_id != self.own.binding.fleet_id {
                state.unsaved.insert(peer);
            }
        }
        Ok(true)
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

    pub fn remove(&self, peer: EndpointId) -> Result<FleetUpdate> {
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
        self.learn(&[entry], false)?;
        Ok(entry)
    }

    pub fn summary_hash(&self) -> [u8; 32] {
        let state = self.state.lock().unwrap();
        let mut hasher = blake3::Hasher::new();
        hasher.update(FLEET_SUMMARY_DOMAIN);
        hasher.update(&(state.known.len() as u64).to_le_bytes());
        for (&id, entry) in &state.known {
            hasher.update(id.as_bytes());
            hasher.update(&[u8::from(entry.removal.is_some())]);
        }
        *hasher.finalize().as_bytes()
    }

    pub fn summary_entries(&self) -> Vec<([u8; 32], bool)> {
        self.state
            .lock()
            .unwrap()
            .known
            .iter()
            .map(|(&id, entry)| (*id.as_bytes(), entry.removal.is_some()))
            .collect()
    }

    pub fn updates_for(&self, peers: &[[u8; 32]]) -> Vec<FleetUpdate> {
        let state = self.state.lock().unwrap();
        peers
            .iter()
            .filter_map(|raw| EndpointId::from_bytes(raw).ok())
            .filter_map(|id| state.known.get(&id).copied())
            .collect()
    }

    pub fn missing_from(&self, remote: &[([u8; 32], bool)]) -> (Vec<[u8; 32]>, Vec<FleetUpdate>) {
        let state = self.state.lock().unwrap();
        let mut remote_map = BTreeMap::new();
        for &(raw, removed) in remote {
            if let Ok(id) = EndpointId::from_bytes(&raw) {
                remote_map.insert(id, removed);
            }
        }
        let mut want = Vec::new();
        for (&id, &remote_removed) in &remote_map {
            match state.known.get(&id) {
                None => want.push(*id.as_bytes()),
                Some(local) if remote_removed && local.removal.is_none() => {
                    want.push(*id.as_bytes());
                }
                _ => {}
            }
        }
        let mut send = Vec::new();
        for (&id, &local) in &state.known {
            match remote_map.get(&id) {
                None => send.push(local),
                Some(&false) if local.removal.is_some() => send.push(local),
                _ => {}
            }
        }
        (want, send)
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

    pub fn track_connection(&self, conn: &Connection) -> bool {
        let mut state = self.state.lock().unwrap();
        if state
            .known
            .get(&conn.remote_id())
            .is_some_and(|e| e.removal.is_some())
        {
            return false;
        }
        state.connections.retain(|c| c.upgrade().is_some());
        state.connections.push(conn.weak_handle());
        true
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
        let conflicting = SignedFleetBinding::new(&peer, &observer);
        assert!(fleets.admit(peer.public(), conflicting).is_err());
        assert!(fleets.remove(peer.public()).is_err());
        fleets.flush()?;
        let restarted = Fleets::open(dir.path(), observer.network_id, &key)?;
        assert_eq!(restarted.fleet_id(peer.public()), Some(other.key.public()));
        Ok(())
    }
}
