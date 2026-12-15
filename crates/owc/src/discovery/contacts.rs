use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;

use iroh::{Endpoint, EndpointAddr, EndpointId, TransportAddr, endpoint::TransportAddrUsage};
use serde::{Deserialize, Serialize};

use crate::network::Network;

const FILE: &str = "iroh-contacts.json";
const LIMIT: usize = 4;
const MAX_BYTES: u64 = 16 * 1024;
const PATHS: usize = 4;

#[derive(Serialize, Deserialize)]
pub(super) struct Contacts {
    network: String,
    recent: Vec<EndpointAddr>,
}

impl Contacts {
    pub(super) fn load(dir: &Path, network: &Network, own: EndpointId) -> Self {
        let network = network.id();
        let mut saved = File::open(dir.join(FILE))
            .ok()
            .and_then(|file| serde_json::from_reader::<_, Self>(file.take(MAX_BYTES)).ok())
            .filter(|saved| saved.network == network)
            .unwrap_or(Self {
                network,
                recent: Vec::new(),
            });
        saved.recent.retain_mut(|addr| {
            Self::limit_paths(addr);
            addr.id != own && !addr.is_empty()
        });
        saved.recent.truncate(LIMIT);
        saved
    }

    pub(super) fn bootstrap(&self, network: &Network) -> Vec<EndpointAddr> {
        network
            .bootstrap
            .iter()
            .map(|ticket| ticket.endpoint_addr())
            .chain(&self.recent)
            .cloned()
            .collect()
    }

    pub(super) async fn connected(&mut self, dir: &Path, endpoint: &Endpoint, id: EndpointId) {
        let Some(info) = endpoint.remote_info(id).await else {
            return;
        };
        let paths = info
            .into_addrs()
            .filter(|path| matches!(path.usage(), TransportAddrUsage::Active))
            .map(|path| path.into_addr());
        if let Err(error) = self.remember(dir, EndpointAddr::from_parts(id, paths)) {
            eprintln!("owc: cannot save neighbour contacts: {error}");
        }
    }

    fn limit_paths(addr: &mut EndpointAddr) {
        addr.addrs.retain(|path| match path {
            TransportAddr::Ip(_) => true,
            TransportAddr::Relay(url) => {
                url.username().is_empty()
                    && url.password().is_none()
                    && url.query().is_none()
                    && url.fragment().is_none()
                    && url.as_str().len() <= 512
            }
            _ => false,
        });
        while addr.addrs.len() > PATHS {
            addr.addrs.pop_last();
        }
    }

    pub(super) fn remember(&mut self, dir: &Path, mut addr: EndpointAddr) -> std::io::Result<()> {
        Self::limit_paths(&mut addr);
        if addr.is_empty() || self.recent.first() == Some(&addr) {
            return Ok(());
        }
        self.recent.retain(|old| old.id != addr.id);
        self.recent.insert(0, addr);
        self.recent.truncate(LIMIT);
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        file.write_all(&serde_json::to_vec(self)?)?;
        file.persist(dir.join(FILE))?;
        Ok(())
    }
}
