use std::fs::File;
use std::io::Read;
use std::path::Path;

use iroh::{
    Endpoint, EndpointAddr, EndpointId, TransportAddr, address_lookup::memory::MemoryLookup,
    endpoint::TransportAddrUsage,
};
use serde::{Deserialize, Serialize};

use crate::network::Network;
use crate::running_peer::fleet::Fleets;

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

    pub(super) fn routes<'a>(
        &'a self,
        network: &'a Network,
        fleets: &'a Fleets,
    ) -> impl Iterator<Item = &'a EndpointAddr> {
        let routes = network.contacts().chain(&self.recent);
        routes.filter(|route| !fleets.removed(route.id))
    }

    pub(super) fn seed(
        &self,
        network: &Network,
        lookup: &MemoryLookup,
        ids: &mut Vec<EndpointId>,
        fleets: &Fleets,
    ) {
        for id in ids.drain(..) {
            lookup.remove_endpoint_info(id);
        }
        for route in self.routes(network, fleets) {
            ids.push(route.id);
            lookup.add_endpoint_info(route.clone());
        }
    }

    pub(super) async fn active(endpoint: &Endpoint, ids: Vec<EndpointId>) -> Vec<EndpointAddr> {
        let mut active = Vec::new();
        for id in ids {
            let Some(info) = endpoint.remote_info(id).await else {
                continue;
            };
            let paths = info
                .into_addrs()
                .filter(|path| matches!(path.usage(), TransportAddrUsage::Active))
                .map(|path| path.into_addr());
            active.push(EndpointAddr::from_parts(id, paths));
        }
        active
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

    pub(super) fn remember(
        &mut self,
        dir: &Path,
        mut active: Vec<EndpointAddr>,
        fleets: &Fleets,
    ) -> std::io::Result<()> {
        active.retain_mut(|addr| {
            Self::limit_paths(addr);
            !addr.is_empty()
        });
        for old in &self.recent {
            if !active.iter().any(|addr| addr.id == old.id) {
                active.push(old.clone());
            }
        }
        active.retain(|addr| !fleets.removed(addr.id));
        active.truncate(LIMIT);
        if self.recent == active {
            return Ok(());
        }
        let updated = Self {
            network: self.network.clone(),
            recent: active,
        };
        let file = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(&file, &updated)?;
        file.as_file().sync_all()?;
        file.persist(dir.join(FILE))?;
        File::open(dir)?.sync_all()?;
        *self = updated;
        Ok(())
    }
}
