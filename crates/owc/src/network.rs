use std::fs::{self, File, OpenOptions};
use std::io;
use std::num::{NonZeroU8, NonZeroU32};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use iroh::{Endpoint, EndpointId, SecretKey, Signature};
use iroh_tickets::{ParseError, Ticket, endpoint::EndpointTicket};
use owc_store::{ArchivePolicy, Store};
use serde::{Deserialize, Serialize};

const FILE: &str = "network.json";
const INVALID: &str = "invalid network invitation";
const LABEL: &[u8] = b"owc:invitation:v1:";

#[derive(Serialize, Deserialize)]
pub struct Membership {
    pub peer: EndpointId,
    pub network: Network,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, clap::Args)]
pub struct Protection {
    #[arg(long, default_value_t = Protection::default().copies, help = "Copies per WARC, sealed parsed part and crawl record, including the original")]
    pub copies: NonZeroU8,
    #[arg(
        long,
        default_value_t = Protection::default().max_age_seconds,
        help = "Seal each open WARC or parsed table stream by this age in seconds"
    )]
    pub max_age_seconds: NonZeroU32,
    #[arg(
        long,
        default_value_t = Protection::default().offline_grace_seconds,
        help = "Wait this many seconds before replacing an offline copy"
    )]
    pub offline_grace_seconds: u32,
}

impl Protection {
    pub fn max_age(self) -> std::time::Duration {
        std::time::Duration::from_secs(self.max_age_seconds.get().into())
    }
}

impl Default for Protection {
    fn default() -> Self {
        Self {
            copies: 2.try_into().unwrap(),
            max_age_seconds: 900.try_into().unwrap(),
            offline_grace_seconds: 86400,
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

impl Membership {
    pub fn load(dir: &Path) -> Result<(Self, SecretKey), String> {
        let file = dir.join(FILE);
        let bytes = fs::read(&file)
            .map_err(|e| format!("{}: {e}; create or join a network first", file.display()))?;
        let saved: Self = serde_json::from_slice(&bytes).map_err(|_| {
            format!(
                "{} is damaged or from an older build; keep the original folder and use `owc --data <fresh-folder> network create` to start a separate collection",
                file.display()
            )
        })?;
        let key = owc_keys::load(dir).map_err(|e| format!("cannot load peer.key: {e}"))?;
        if key.public() != saved.peer {
            return Err("peer.key does not match the saved peer identity".into());
        }
        Ok((saved, key))
    }

    pub fn open_store(dir: &Path) -> Result<(Self, SecretKey, Store), String> {
        let (saved, key) = Self::load(dir)?;
        let policy = ArchivePolicy {
            max_age: saved.network.protection.max_age(),
            ..Default::default()
        };
        let store =
            Store::open_with(dir, policy).map_err(|error| format!("{}: {error}", dir.display()))?;
        if saved.peer != store.peer() {
            return Err("the peer key changed while opening the store".into());
        }
        Ok((saved, key, store))
    }
}

impl Network {
    pub fn new(name: Option<String>) -> Result<Self, String> {
        Self::create(name, Protection::default())
    }

    pub fn create(name: Option<String>, protection: Protection) -> Result<Self, String> {
        if !valid_name(name.as_deref()) {
            return Err(
                "use a non-blank name of at most 128 bytes without control characters".into(),
            );
        }
        Ok(Self {
            protection,
            topic: rand::random(),
            name,
            bootstrap: None,
        })
    }

    pub fn join(ticket: &str) -> Result<Self, String> {
        if ticket.len() > 8192 {
            return Err(INVALID.into());
        }
        Invitation::decode_string(ticket)
            .map(|invite| invite.network)
            .map_err(|_| INVALID.into())
    }

    pub fn id(&self) -> String {
        blake3::hash(&self.topic).to_string()
    }

    pub fn initialise(self, dir: &Path) -> io::Result<Membership> {
        let peer = owc_keys::create(dir)?.public();
        let saved = Membership {
            peer,
            network: self,
        };
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(dir.join(FILE))?;
        serde_json::to_writer(&file, &saved)?;
        file.sync_all()?;
        File::open(dir)?.sync_all()?;
        Ok(saved)
    }

    pub(crate) fn invite(&self, endpoint: &Endpoint) -> String {
        let network = Network {
            protection: self.protection,
            topic: self.topic,
            name: self.name.clone(),
            bootstrap: Some(EndpointTicket::new(endpoint.addr())),
        };
        let signature = endpoint.secret_key().sign(&network.invitation_message());
        Invitation { network, signature }.encode_string()
    }

    fn invitation_message(&self) -> Vec<u8> {
        let mut message = LABEL.to_vec();
        serde_json::to_writer(&mut message, self).unwrap();
        message
    }
}

fn valid_name(name: Option<&str>) -> bool {
    name.is_none_or(|name| {
        !name.trim().is_empty() && name.len() <= 128 && !name.chars().any(char::is_control)
    })
}

struct Invitation {
    network: Network,
    signature: Signature,
}

impl Ticket for Invitation {
    const KIND: &'static str = "owc1";

    fn encode_bytes(&self) -> Vec<u8> {
        let mut bytes = self.network.invitation_message();
        bytes.extend(self.signature.to_bytes());
        bytes
    }

    fn decode_bytes(bytes: &[u8]) -> Result<Self, ParseError> {
        let invalid = || ParseError::verification_failed(INVALID);
        let (message, signature) = bytes.split_last_chunk::<64>().ok_or_else(invalid)?;
        let signature = Signature::from_bytes(signature);
        let network: Network =
            serde_json::from_slice(message.strip_prefix(LABEL).ok_or_else(invalid)?)
                .map_err(|_| invalid())?;
        let inviter = network
            .bootstrap
            .as_ref()
            .ok_or_else(invalid)?
            .endpoint_addr();
        if !valid_name(network.name.as_deref())
            || message != network.invitation_message()
            || inviter.id.verify(message, &signature).is_err()
        {
            return Err(invalid());
        }
        Ok(Self { network, signature })
    }
}
