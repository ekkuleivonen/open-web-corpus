use std::fs;
use std::io;
use std::path::Path;

use iroh::{Endpoint, EndpointAddr, EndpointId, SecretKey, Signature};
use iroh_tickets::{ParseError, Ticket, endpoint::EndpointTicket};
use owc_control::{MAX_INVITATION, check_network_name};
use owc_keys::{FleetSecret, replace_private, save_private};
use owc_store::{ArchivePolicy, Store};
use serde::{Deserialize, Serialize};

use crate::replication::uptime;

const FILE: &str = "network.json";
pub const DELETING: &str = "deleting";

pub fn interrupted_deletion(dir: &Path) -> String {
    format!(
        "This peer was being deleted when OWC stopped. To finish, run `owc peer delete`. If you restored this folder and want to keep it, remove only the file {} and start the peer again.",
        dir.join(DELETING).display()
    )
}

pub fn check_deletion(dir: &Path) -> Result<(), String> {
    let marker = dir.join(DELETING);
    if marker.try_exists().map_err(|e| e.to_string())? || marker.is_symlink() {
        return Err(interrupted_deletion(dir));
    }
    Ok(())
}

const INVALID: &str = "invalid invitation; check the complete invitation or ask for a new one";
const LABEL: &[u8] = b"owc:invitation:v3:";
pub const SOLO_REFUSAL: &str = "this peer is in solo mode; start a network with `owc network create --name <name>` or join one with `owc join`";

#[derive(Serialize, Deserialize)]
pub struct Membership {
    pub peer: EndpointId,
    pub fleet_id: EndpointId,
    pub network: Network,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub solo: bool,
}

const DEFAULT_SETTINGS_0_1_29: &[u8] = br#"{"max_age_seconds":900}"#;

#[derive(Serialize, Deserialize)]
pub struct Network {
    #[cfg(test)]
    #[serde(skip)]
    pub(crate) test_settings: crate::release::Settings,
    pub(crate) topic: [u8; 32],
    pub name: Option<String>,
    pub(crate) bootstrap: Option<EndpointTicket>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) contacts: Vec<EndpointTicket>,
}

pub(crate) fn startup_error(error: impl std::fmt::Display) -> String {
    format!(
        "{error}. Keep the data folder as it is and check your backup before changing any file."
    )
}

impl Membership {
    pub fn load(dir: &Path) -> Result<(Self, SecretKey), String> {
        let file = dir.join(FILE);
        let bytes = fs::read(&file)
            .map_err(|e| format!("{}: {e}; create or join a network first", file.display()))?;
        let saved: Self = serde_json::from_slice(&bytes).map_err(|_| {
            format!(
                "{} is damaged or from an older build; create or join a network to replace it",
                file.display()
            )
        })?;
        let key = owc_keys::load(dir).map_err(|e| format!("cannot load peer.key: {e}"))?;
        if key.public() != saved.peer {
            return Err("peer.key does not match the saved peer identity".into());
        }
        saved.fleet_secret(dir)?;
        Ok((saved, key))
    }

    pub fn fleet_secret(&self, dir: &Path) -> Result<FleetSecret, String> {
        let fleet = FleetSecret::load(dir).map_err(|e| format!("cannot load fleet.key: {e}"))?;
        if fleet.network_id != self.network.network_id() || fleet.key.public() != self.fleet_id {
            return Err("fleet.key does not match the saved network and fleet".into());
        }
        Ok(fleet)
    }

    pub fn open_store(dir: &Path) -> Result<(Self, SecretKey, Store), String> {
        Self::open_store_with_clock(dir, std::time::SystemTime::now)
    }

    pub fn open_store_with_clock(
        dir: &Path,
        now: impl Fn() -> std::time::SystemTime + Send + 'static,
    ) -> Result<(Self, SecretKey, Store), String> {
        check_deletion(dir)?;
        let (saved, key) = Self::load(dir)?;
        let policy = ArchivePolicy {
            now: Box::new(now),
            max_age: crate::release::settings()?.max_age(),
            ..Default::default()
        };
        let store = Store::open_with(dir, policy).map_err(|error| {
            let message = format!("{}: {error}", dir.display());
            if error.kind() == io::ErrorKind::WouldBlock {
                message
            } else {
                startup_error(message)
            }
        })?;
        check_deletion(dir)?;
        if saved.peer != store.peer() {
            return Err("the peer key changed while opening the store".into());
        }
        let fleet = store.fleet_binding();
        if saved.fleet_id != fleet.fleet_id || saved.network.network_id() != fleet.network_id {
            return Err("the fleet secret changed while opening the store".into());
        }
        Ok((saved, key, store))
    }

    pub fn promote(&mut self, dir: &Path, name: Option<String>) -> Result<(), String> {
        if !self.solo {
            return Err("this peer is already in a network".into());
        }
        if let Some(label) = &name {
            check_network_name(label)?;
        }
        uptime::begin(dir).map_err(|e| e.to_string())?;
        self.network.name = name;
        self.solo = false;
        self.save(dir)
    }

    pub fn add_contacts(&mut self, dir: &Path, newer: Network) -> Result<(), String> {
        for contact in newer.bootstrap.into_iter().chain(newer.contacts) {
            let addr = contact.endpoint_addr();
            if addr.id != self.peer && !self.network.contacts().any(|known| known == addr) {
                self.network.contacts.push(contact);
            }
        }
        self.save(dir)
    }

    fn save(&self, dir: &Path) -> Result<(), String> {
        let bytes = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        replace_private(&dir.join(FILE), &bytes).map_err(|e| e.to_string())
    }
}

impl Network {
    pub fn new(name: Option<String>) -> Result<Self, String> {
        if let Some(label) = &name {
            check_network_name(label)?;
        }
        Ok(Self {
            #[cfg(test)]
            test_settings: Default::default(),
            topic: rand::random(),
            name,
            bootstrap: None,
            contacts: Vec::new(),
        })
    }

    pub fn join(ticket: &str) -> Result<Joined, String> {
        if ticket.len() == 64 && ticket.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("a network ID is not an invitation; ask a member for an invitation".into());
        }
        if ticket.len() > MAX_INVITATION {
            return Err(INVALID.into());
        }
        let invitation = Invitation::decode_string(ticket).map_err(|_| INVALID)?;
        if invitation.encode_string() != ticket {
            return Err(INVALID.into());
        }
        let Contents {
            network: invited,
            fleet,
        } = invitation.contents;
        if let Some(old) = invited.protection
            && serde_json::to_vec(&old).unwrap() != DEFAULT_SETTINGS_0_1_29
        {
            return Err(
                "This invitation uses different network settings. Please ask for a new invitation."
                    .into(),
            );
        }
        let network = invited.record;
        let fleet = fleet.map(|seed| FleetSecret {
            network_id: network.network_id(),
            key: SecretKey::from_bytes(&seed),
        });
        Ok(Joined { network, fleet })
    }

    pub fn id(&self) -> String {
        blake3::Hash::from(self.network_id()).to_string()
    }

    pub fn network_id(&self) -> [u8; 32] {
        *blake3::hash(&self.topic).as_bytes()
    }

    pub(crate) fn membership_key(&self) -> [u8; 32] {
        *blake3::keyed_hash(&self.topic, DEFAULT_SETTINGS_0_1_29).as_bytes()
    }

    pub fn initialise(self, dir: &Path) -> io::Result<Membership> {
        let fleet = FleetSecret::generate(self.network_id());
        self.initialise_fleet_mode(dir, fleet, false)
    }

    pub fn initialise_solo(self, dir: &Path) -> io::Result<Membership> {
        let fleet = FleetSecret::generate(self.network_id());
        self.initialise_fleet_mode(dir, fleet, true)
    }

    pub fn initialise_fleet(self, dir: &Path, fleet: FleetSecret) -> io::Result<Membership> {
        self.initialise_fleet_mode(dir, fleet, false)
    }

    fn initialise_fleet_mode(
        self,
        dir: &Path,
        fleet: FleetSecret,
        solo: bool,
    ) -> io::Result<Membership> {
        if fleet.network_id != self.network_id() {
            return Err(io::Error::other(
                "fleet secret belongs to a different network",
            ));
        }
        let peer = owc_keys::create(dir, &fleet)?.public();
        if !solo {
            uptime::begin(dir).map_err(io::Error::other)?;
        }
        let saved = Membership {
            peer,
            fleet_id: fleet.key.public(),
            network: self,
            solo,
        };
        save_private(&dir.join(FILE), &serde_json::to_vec(&saved)?)?;
        Ok(saved)
    }

    pub fn invite_fleet(
        dir: &Path,
        saved: &Membership,
        peer: &SecretKey,
        ticket: &str,
        path: &Path,
    ) -> Result<(), String> {
        let ticket = Self::fleet_invitation(dir, saved, peer, ticket)?;
        save_private(path, ticket.as_bytes()).map_err(|e| e.to_string())
    }

    pub fn fleet_invitation(
        dir: &Path,
        saved: &Membership,
        peer: &SecretKey,
        ticket: &str,
    ) -> Result<String, String> {
        let Joined { network, fleet } = Self::join(ticket)?;
        if fleet.is_some()
            || network.membership_key() != saved.network.membership_key()
            || network.name != saved.network.name
            || network.bootstrap.as_ref().unwrap().endpoint_addr().id != peer.public()
        {
            return Err("network invitation is not from this peer".into());
        }
        let fleet = saved.fleet_secret(dir)?;
        let ticket = Invitation::sign(network, Some(fleet.key.to_bytes()), peer);
        if ticket.len() > MAX_INVITATION {
            return Err("too many contact addresses for a fleet invitation".into());
        }
        Ok(ticket)
    }

    pub(crate) fn contacts(&self) -> impl Iterator<Item = &EndpointAddr> {
        let contacts = self.bootstrap.iter().chain(&self.contacts);
        contacts.map(EndpointTicket::endpoint_addr)
    }

    pub(crate) fn invite(&self, endpoint: &Endpoint, contacts: Vec<EndpointId>) -> String {
        let network = Network {
            #[cfg(test)]
            test_settings: Default::default(),
            topic: self.topic,
            name: self.name.clone(),
            bootstrap: Some(EndpointTicket::new(endpoint.addr())),
            contacts: contacts
                .into_iter()
                .map(|id| EndpointTicket::new(id.into()))
                .collect(),
        };
        Invitation::sign(network, None, endpoint.secret_key())
    }
}

pub struct Joined {
    pub network: Network,
    pub fleet: Option<FleetSecret>,
}

#[derive(Serialize, Deserialize)]
struct InvitedNetwork {
    #[serde(skip_serializing_if = "Option::is_none")]
    protection: Option<serde_json::Value>,
    #[serde(flatten)]
    record: Network,
}

#[derive(Serialize, Deserialize)]
struct Contents {
    network: InvitedNetwork,
    fleet: Option<[u8; 32]>,
}

impl Contents {
    fn message(&self) -> Vec<u8> {
        let mut message = LABEL.to_vec();
        serde_json::to_writer(&mut message, self).unwrap();
        message
    }
}

struct Invitation {
    contents: Contents,
    signature: Signature,
}

impl Invitation {
    fn sign(network: Network, fleet: Option<[u8; 32]>, peer: &SecretKey) -> String {
        let contents = Contents {
            network: InvitedNetwork {
                protection: None,
                record: network,
            },
            fleet,
        };
        let signature = peer.sign(&contents.message());
        Self {
            contents,
            signature,
        }
        .encode_string()
    }
}

impl Ticket for Invitation {
    const KIND: &'static str = "owc3";

    fn encode_bytes(&self) -> Vec<u8> {
        let mut bytes = self.contents.message();
        bytes.extend(self.signature.to_bytes());
        bytes
    }

    fn decode_bytes(bytes: &[u8]) -> Result<Self, ParseError> {
        let invalid = || ParseError::verification_failed(INVALID);
        let (message, signature) = bytes.split_last_chunk::<64>().ok_or_else(invalid)?;
        let signature = Signature::from_bytes(signature);
        let contents: Contents =
            serde_json::from_slice(message.strip_prefix(LABEL).ok_or_else(invalid)?)
                .map_err(|_| invalid())?;
        let network = &contents.network.record;
        let inviter = network
            .bootstrap
            .as_ref()
            .ok_or_else(invalid)?
            .endpoint_addr();
        if let Some(name) = &network.name {
            check_network_name(name).map_err(|_| invalid())?;
        }
        if inviter.id.verify(message, &signature).is_err() {
            return Err(invalid());
        }
        Ok(Self {
            contents,
            signature,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_invitations_and_membership_keys_from_0_1_29_still_work() {
        let mut joined = Network::join("owc3n53wgotjnz3gs5dboruw63r2oyztu6zcnzsxi53pojvseot3ejyhe33umvrxi2lpnyrdu6zcnvqxqx3bm5sv643fmnxw4zdtei5dsmbqpuwce5dpobuwgir2lm2delbugiwdimrmgqzcynbsfq2delbugiwdimrmgqzcynbsfq2delbugiwdimrmgqzcynbsfq2delbugiwdimrmgqzcynbsfq2delbugiwdimrmgqzcynbsfq2delbugiwdimrmgqzcynbsfq2delbugjosyitomfwwkir2ejhgk53teiwceytpn52hg5dsmfyceorcmvxgi4dpnfxhiyleozsxkm3emq2gw33gmvrxmnrwozuwq53fpjxxs6bupjvxem3xoyzdo3bugy2hg2ljobxxkmtjovutg2tdpfqwcit5fqrgm3dfmv2ceotoovwgy7nmlulpg6cizabbm7gdarlzytg7uu6wkgprmtwwldm3wdvvfvwzb23tlok5ov5wepdngrvnyfejtu6hc7zwjrnhn6d5dpqozixhrwvai").unwrap();
        assert_eq!(joined.network.name.as_deref(), Some("News"));
        assert_eq!(joined.network.topic, [42; 32]);
        joined.network.test_settings.max_age_seconds = 5.try_into().unwrap();
        assert_eq!(
            blake3::Hash::from(joined.network.membership_key()).to_string(),
            "de69c1b9b3052a8e7e967776a27fabb4ec7246c3aa319365458512393663fbc2"
        );
        assert!(
            serde_json::to_value(&joined.network)
                .unwrap()
                .get("protection")
                .is_none()
        );
    }

    #[test]
    fn an_invitation_with_different_settings_needs_replacing() {
        let error = Network::join("owc3n53wgotjnz3gs5dboruw63r2oyztu6zcnzsxi53pojvseot3ejyhe33umvrxi2lpnyrdu6zcnvqxqx3bm5sv643fmnxw4zdtei5dsmbqfqrhezlqn5zhix3torqxsx3vobpxgzldn5xgi4zchi2h2lbcorxxa2ldei5fwnbsfq2delbugiwdimrmgqzcynbsfq2delbugiwdimrmgqzcynbsfq2delbugiwdimrmgqzcynbsfq2delbugiwdimrmgqzcynbsfq2delbugiwdimrmgqzcynbsfq2delbugiwdimrmgqzcynbsfq2dexjmejxgc3lfei5cettfo5zselbcmjxw65dtorzgc4bchirgk3teobxws3tumfshmzlvgnsgindln5tgky3wgy3hm2lio5sxu33zpa2hu23sgn3xmmrxnq2dmndtnfuxa33vgjuxk2jtnjrxsylbej6syitgnrswk5bchjxhk3dmpuefixa46rds36d5uwf2kewtie7nb74vkdhcrl4esvbbo77e7x4wxxgley2vgriml5ywmvixyjpgv656rsyqxh3egsh3eebblqe7a6ah").err().unwrap();
        assert!(error.contains("different network settings"), "{error}");
    }
}
