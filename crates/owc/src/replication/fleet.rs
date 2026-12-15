use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, ensure};
use iroh::{
    EndpointId, SecretKey, Signature,
    endpoint::{AfterHandshakeOutcome, Connection, EndpointHooks, WeakConnectionHandle},
};
use owc_keys::{FleetBinding, FleetSecret};
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;

use super::disk;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Proof {
    pub peer: EndpointId,
    pub binding: FleetBinding,
    signature: Signature,
}

fn message(label: &str, peer: EndpointId, binding: &FleetBinding) -> Vec<u8> {
    serde_json::to_vec(&(label, peer, binding)).unwrap()
}

impl Proof {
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
pub(crate) struct Entry {
    pub proof: Proof,
    removal: Option<Signature>,
}

impl From<Proof> for Entry {
    fn from(proof: Proof) -> Self {
        Self {
            proof,
            removal: None,
        }
    }
}

impl Entry {
    fn verify(&self, network: [u8; 32]) -> Result<()> {
        self.proof.verify(network)?;
        if let Some(signature) = self.removal {
            self.proof
                .binding
                .fleet_id
                .verify(&self.proof.removal(), &signature)?;
        }
        Ok(())
    }
}

#[derive(Default)]
struct State {
    known: BTreeMap<EndpointId, Entry>,
    pending: BTreeSet<EndpointId>,
    unsaved: bool,
    connections: Vec<WeakConnectionHandle>,
}

pub(crate) struct Fleets {
    pub own: Proof,
    secret: FleetSecret,
    path: PathBuf,
    state: Mutex<State>,
    pub changed: Notify,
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
        let own = Proof::new(key, &secret);
        let path = dir.join("fleets.json");
        let mut state = State {
            known: disk::read(&path)?,
            ..Default::default()
        };
        for (peer, entry) in &state.known {
            ensure!(*peer == entry.proof.peer);
            entry.verify(network)?;
        }
        let local = state.known.entry(own.peer).or_insert(Entry::from(own));
        ensure!(local.proof == own, "peer belongs to another fleet");
        Ok(Arc::new(Self {
            own,
            secret,
            path,
            state: Mutex::new(state),
            changed: Notify::new(),
        }))
    }

    pub fn fleet_id(&self, peer: EndpointId) -> Option<EndpointId> {
        self.state
            .lock()
            .unwrap()
            .known
            .get(&peer)
            .map(|entry| entry.proof.binding.fleet_id)
    }

    pub fn removed(&self, peer: EndpointId) -> bool {
        self.state
            .lock()
            .unwrap()
            .known
            .get(&peer)
            .is_some_and(|e| e.removal.is_some())
    }

    pub fn admit(&self, peer: EndpointId, proof: Proof) -> Result<()> {
        ensure!(peer == proof.peer, "wrong peer ID");
        self.learn(proof.into())?;
        ensure!(!self.removed(peer), "removed peer ID");
        Ok(())
    }

    pub fn learn(&self, entry: Entry) -> Result<()> {
        let peer = entry.proof.peer;
        let mut state = self.state.lock().unwrap();
        if let Some(known) = state.known.get(&peer) {
            ensure!(entry.proof == known.proof, "conflicting fleet binding");
            if entry.removal.is_none() || *known == entry {
                return Ok(());
            }
        }
        entry.verify(self.secret.network_id)?;
        if entry.removal.is_some() || entry.proof.binding.fleet_id == self.own.binding.fleet_id {
            let mut next = state.known.clone();
            next.insert(peer, entry);
            disk::save(&self.path, &next)?;
            state.known = next;
            state.unsaved = false;
        } else {
            state.known.insert(peer, entry);
            state.unsaved = true;
        }
        state.pending.insert(peer);
        self.changed.notify_one();
        if entry.removal.is_some() {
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
        }
        Ok(())
    }

    pub fn flush(&self) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        if state.unsaved {
            disk::save(&self.path, &state.known)?;
            state.unsaved = false;
        }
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
            entry.proof.binding.fleet_id == self.own.binding.fleet_id,
            "peer belongs to another fleet"
        );
        entry.removal = Some(self.secret.key.sign(&entry.proof.removal()));
        self.learn(entry)
    }

    pub fn updates(&self, all: bool) -> Vec<Entry> {
        let mut state = self.state.lock().unwrap();
        let pending = std::mem::take(&mut state.pending);
        if all {
            state
                .known
                .values()
                .filter(|entry| entry.proof.peer != self.own.peer || entry.removal.is_some())
                .copied()
                .collect()
        } else {
            pending.into_iter().map(|id| state.known[&id]).collect()
        }
    }

    pub fn removals(&self) -> Vec<Entry> {
        self.state
            .lock()
            .unwrap()
            .known
            .values()
            .filter(|e| e.removal.is_some())
            .copied()
            .collect()
    }

    pub fn ids(&self) -> BTreeMap<EndpointId, EndpointId> {
        self.state
            .lock()
            .unwrap()
            .known
            .iter()
            .map(|(peer, entry)| (*peer, entry.proof.binding.fleet_id))
            .collect()
    }
}

pub(crate) struct Admission(pub Arc<Fleets>);

impl std::fmt::Debug for Admission {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Admission")
    }
}

impl EndpointHooks for Admission {
    async fn after_handshake(&self, conn: &Connection) -> AfterHandshakeOutcome {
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
        let valid = Proof::new(&peer, &other);
        assert!(fleets.admit(key.public(), valid).is_err());
        let wrong = Proof::new(&peer, &FleetSecret::generate([2; 32]));
        assert!(fleets.admit(peer.public(), wrong).is_err());
        let forged = Proof {
            binding: observer.bind(peer.public()),
            ..valid
        };
        assert!(
            fleets
                .learn(Entry {
                    proof: forged,
                    removal: Some(observer.key.sign(&forged.removal()))
                })
                .is_err()
        );
        let mut altered = valid;
        altered.binding.signature = observer.bind(peer.public()).signature;
        altered.signature = peer.sign(&message("owc:peer", altered.peer, &altered.binding));
        assert!(fleets.admit(peer.public(), altered).is_err());
        assert!(
            fleets
                .learn(Entry {
                    proof: valid,
                    removal: Some(observer.key.sign(&valid.removal()))
                })
                .is_err()
        );
        assert_eq!(fleets.ids().len(), 1);
        fleets.admit(peer.public(), valid)?;
        assert!(fleets.remove(peer.public()).is_err());
        fleets.flush()?;
        let restarted = Fleets::open(dir.path(), observer.network_id, &key)?;
        assert_eq!(restarted.fleet_id(peer.public()), Some(other.key.public()));
        Ok(())
    }
}
