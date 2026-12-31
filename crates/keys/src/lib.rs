#[cfg(not(unix))]
use std::fs;
#[cfg(unix)]
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;

pub use iroh_base::SecretKey;
use iroh_base::{EndpointId, Signature};
use serde::{Deserialize, Serialize};

const KEY: &str = "peer.key";
pub const FLEET_KEY: &str = "fleet.key";

pub fn load(dir: &Path) -> io::Result<SecretKey> {
    let bytes = fs::read(dir.join(KEY))?;
    let seed = bytes
        .try_into()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "peer.key is not 32 bytes"))?;
    Ok(SecretKey::from_bytes(&seed))
}

#[cfg(unix)]
pub fn sync_dir(dir: &Path) -> io::Result<()> {
    File::open(dir)?.sync_all()
}

#[cfg(not(unix))]
pub fn sync_dir(_dir: &Path) -> io::Result<()> {
    Ok(())
}

pub fn save_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(path)?;
    sync_dir(dir)
}

pub fn replace_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    replace_private_if(path, bytes, || Ok(()))
}

pub fn replace_private_if(
    path: &Path,
    bytes: &[u8],
    check: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    check()?;
    temp.persist(path).map_err(|error| error.error)?;
    sync_dir(dir)
}

pub fn create(dir: &Path, fleet: &FleetSecret) -> io::Result<SecretKey> {
    let key = SecretKey::generate();
    save_private(&dir.join(KEY), &key.to_bytes())?;
    fleet.save(&dir.join(FLEET_KEY))?;
    Ok(key)
}

pub struct FleetSecret {
    pub network_id: [u8; 32],
    pub key: SecretKey,
}

impl FleetSecret {
    pub fn generate(network_id: [u8; 32]) -> Self {
        Self {
            network_id,
            key: SecretKey::generate(),
        }
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        save_private(path, &self.encode())
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut bytes = self.network_id.to_vec();
        bytes.extend(self.key.to_bytes());
        bytes.extend(
            self.key
                .sign(&[b"owc:fleet-secret:".as_slice(), &self.network_id].concat())
                .to_bytes(),
        );
        bytes
    }

    pub fn load(dir: &Path) -> io::Result<Self> {
        Self::decode(&fs::read(dir.join(FLEET_KEY))?)
    }

    pub fn decode(bytes: &[u8]) -> io::Result<Self> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid fleet secret");
        let (network_id, rest) = bytes.split_first_chunk().ok_or_else(invalid)?;
        let (key, signature) = rest.split_first_chunk().ok_or_else(invalid)?;
        let key = SecretKey::from_bytes(key);
        key.public()
            .verify(
                &[b"owc:fleet-secret:".as_slice(), network_id].concat(),
                &Signature::from_bytes(signature.try_into().map_err(|_| invalid())?),
            )
            .map_err(|_| invalid())?;
        Ok(Self {
            network_id: *network_id,
            key,
        })
    }

    pub fn bind(&self, peer: EndpointId) -> FleetBinding {
        FleetBinding {
            network_id: self.network_id,
            fleet_id: self.key.public(),
            signature: self.key.sign(&message(&self.network_id, peer)),
        }
    }
}

fn message(network_id: &[u8; 32], peer: EndpointId) -> Vec<u8> {
    [
        b"owc:fleet-binding:".as_slice(),
        network_id,
        peer.as_bytes(),
    ]
    .concat()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FleetBinding {
    pub network_id: [u8; 32],
    pub fleet_id: EndpointId,
    pub signature: Signature,
}

impl FleetBinding {
    pub fn verify(&self, peer: EndpointId) -> io::Result<()> {
        self.fleet_id
            .verify(&message(&self.network_id, peer), &self.signature)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid fleet binding"))
    }
}
