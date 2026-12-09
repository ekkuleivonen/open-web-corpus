use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::Duration;

use igd_next::aio::Gateway;
use igd_next::aio::tokio::{Tokio, search_gateway};
use igd_next::{PortMappingProtocol, SearchOptions};
use tokio::net::UdpSocket;
use tokio::time::timeout;

use crate::policy::DialPolicy;

const PORT_DESCRIPTION: &str = "owc";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MapFailure {
    NonPublicExternal(IpAddr),
    Unavailable(String),
}

#[derive(Clone)]
pub(crate) struct IgdLease {
    gateway: Gateway<Tokio>,
    external: SocketAddr,
    local: SocketAddr,
    lease_seconds: u32,
}

impl IgdLease {
    pub(crate) fn external(&self) -> SocketAddr {
        self.external
    }

    pub(crate) async fn map_udp<P: DialPolicy>(
        local_port: u16,
        policy: &P,
        search_timeout: Duration,
        lease_seconds: u32,
    ) -> Result<IgdLease, MapFailure> {
        let mut options = SearchOptions::default();
        options.timeout = Some(search_timeout);
        let gateway = search_gateway(options)
            .await
            .map_err(|error| MapFailure::Unavailable(error.to_string()))?;

        let external_ip = timeout(search_timeout, gateway.get_external_ip())
            .await
            .map_err(|_| MapFailure::Unavailable("gateway external ip timed out".to_owned()))?
            .map_err(|error| MapFailure::Unavailable(error.to_string()))?;

        if !policy.allows(external_ip) {
            return Err(MapFailure::NonPublicExternal(external_ip));
        }

        let local_ip = local_ipv4_for(gateway.addr)
            .await
            .map_err(MapFailure::Unavailable)?;
        let local = SocketAddr::V4(SocketAddrV4::new(local_ip, local_port));

        let external_port = timeout(
            search_timeout,
            add_udp_mapping(&gateway, local, lease_seconds),
        )
        .await
        .map_err(|_| MapFailure::Unavailable("gateway port mapping timed out".to_owned()))?
        .map_err(MapFailure::Unavailable)?;

        let external = SocketAddr::new(external_ip, external_port);
        Ok(IgdLease {
            gateway,
            external,
            local,
            lease_seconds,
        })
    }

    pub(crate) async fn renew(&self, deadline: Duration) -> Result<(), String> {
        match timeout(
            deadline,
            self.gateway.add_port(
                PortMappingProtocol::UDP,
                self.external.port(),
                self.local,
                self.lease_seconds,
                PORT_DESCRIPTION,
            ),
        )
        .await
        {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) => Err(error.to_string()),
            Err(_) => Err("gateway port renewal timed out".to_owned()),
        }
    }

    pub(crate) async fn unmap(self, deadline: Duration) -> Result<(), String> {
        match timeout(
            deadline,
            self.gateway
                .remove_port(PortMappingProtocol::UDP, self.external.port()),
        )
        .await
        {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) => Err(format!(
                "closing router port {} failed: {error}",
                self.external.port()
            )),
            Err(_) => Err(format!(
                "closing router port {} timed out",
                self.external.port()
            )),
        }
    }
}

async fn add_udp_mapping(
    gateway: &Gateway<Tokio>,
    local: SocketAddr,
    lease_seconds: u32,
) -> Result<u16, String> {
    match gateway
        .add_port(
            PortMappingProtocol::UDP,
            local.port(),
            local,
            lease_seconds,
            PORT_DESCRIPTION,
        )
        .await
    {
        Ok(()) => Ok(local.port()),
        Err(_) => gateway
            .add_any_port(
                PortMappingProtocol::UDP,
                local,
                lease_seconds,
                PORT_DESCRIPTION,
            )
            .await
            .map_err(|error| error.to_string()),
    }
}

async fn local_ipv4_for(gateway: SocketAddr) -> Result<Ipv4Addr, String> {
    let socket = UdpSocket::bind(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)))
        .await
        .map_err(|error| error.to_string())?;
    socket
        .connect(gateway)
        .await
        .map_err(|error| error.to_string())?;
    match socket.local_addr().map_err(|error| error.to_string())?.ip() {
        IpAddr::V4(ip) => Ok(ip),
        IpAddr::V6(_) => Err("gateway route did not yield an IPv4 address".to_owned()),
    }
}
