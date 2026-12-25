use std::fs;
use std::io;
use std::num::{NonZeroU32, NonZeroU64};
use std::path::Path;

use iroh::{Endpoint, EndpointId, SecretKey, Signature};
use iroh_tickets::{ParseError, Ticket, endpoint::EndpointTicket};
use owc_control::{MAX_INVITATION, check_network_name};
use owc_keys::{FleetSecret, replace_private, save_private};
use owc_store::{ArchivePolicy, Store};
use serde::{Deserialize, Serialize};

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, clap::Args)]
pub struct Protection {
    #[arg(
        long,
        default_value_t = Protection::default().max_age_seconds,
        help = "Seal each open WARC or parsed table stream by this age in seconds"
    )]
    pub max_age_seconds: NonZeroU32,
    #[arg(long, default_value_t = default_stay_up(), help = "How many seconds a peer report stays on the board")]
    #[serde(
        default = "default_stay_up",
        skip_serializing_if = "is_default_stay_up"
    )]
    pub report_stay_up_seconds: NonZeroU32,
    #[arg(long, default_value_t = default_site_requests(), help = "Maximum requests per site in any second, per dispatcher")]
    #[serde(
        default = "default_site_requests",
        skip_serializing_if = "is_default_site_requests"
    )]
    pub site_requests_per_second: NonZeroU32,
    #[arg(long, default_value_t = default_segment_archive_bytes(), help = "Target size of each site segment in sealed chunk bytes (256 MiB by default)")]
    #[serde(
        rename = "piece_archive_bytes",
        default = "default_segment_archive_bytes",
        skip_serializing_if = "is_default_segment_archive_bytes"
    )]
    pub segment_archive_bytes: NonZeroU64,
}

fn default_segment_archive_bytes() -> NonZeroU64 {
    NonZeroU64::new(256 * 1024 * 1024).unwrap()
}

fn is_default_segment_archive_bytes(bytes: &NonZeroU64) -> bool {
    *bytes == default_segment_archive_bytes()
}

fn default_site_requests() -> NonZeroU32 {
    NonZeroU32::new(100).unwrap()
}

fn is_default_site_requests(limit: &NonZeroU32) -> bool {
    *limit == default_site_requests()
}

fn default_stay_up() -> NonZeroU32 {
    NonZeroU32::new(3 * 86400).unwrap()
}

fn is_default_stay_up(seconds: &NonZeroU32) -> bool {
    *seconds == default_stay_up()
}

impl Protection {
    pub fn max_age(self) -> std::time::Duration {
        std::time::Duration::from_secs(self.max_age_seconds.get().into())
    }
}

impl Default for Protection {
    fn default() -> Self {
        Self {
            max_age_seconds: 900.try_into().unwrap(),
            report_stay_up_seconds: default_stay_up(),
            site_requests_per_second: default_site_requests(),
            segment_archive_bytes: default_segment_archive_bytes(),
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct Network {
    pub protection: Protection,
    pub(crate) topic: [u8; 32],
    pub name: Option<String>,
    pub(crate) bootstrap: Option<EndpointTicket>,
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
            max_age: saved.network.protection.max_age(),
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
        self.network.name = name;
        self.solo = false;
        let bytes = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        replace_private(&dir.join(FILE), &bytes).map_err(|e| e.to_string())
    }
}

impl Network {
    pub fn new(name: Option<String>) -> Result<Self, String> {
        Self::create(name, Protection::default())
    }

    pub fn create(name: Option<String>, protection: Protection) -> Result<Self, String> {
        if let Some(label) = &name {
            check_network_name(label)?;
        }
        Ok(Self {
            protection,
            topic: rand::random(),
            name,
            bootstrap: None,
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
        let Contents { network, fleet } = invitation.contents;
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
        *blake3::keyed_hash(&self.topic, &serde_json::to_vec(&self.protection).unwrap()).as_bytes()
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

    pub(crate) fn invite(&self, endpoint: &Endpoint) -> String {
        let network = Network {
            protection: self.protection,
            topic: self.topic,
            name: self.name.clone(),
            bootstrap: Some(EndpointTicket::new(endpoint.addr())),
        };
        Invitation::sign(network, None, endpoint.secret_key())
    }
}

pub struct Joined {
    pub network: Network,
    pub fleet: Option<FleetSecret>,
}

#[derive(Serialize, Deserialize)]
struct Contents {
    network: Network,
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
        let contents = Contents { network, fleet };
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
        let network = &contents.network;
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
