use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use igd_next::aio::Gateway;
use igd_next::aio::tokio::{Tokio, search_gateway};
use igd_next::{PortMappingProtocol, SearchOptions};
use tokio::net::UdpSocket;
use tokio::task::JoinHandle;
use tokio::time::{Instant, timeout};

use crate::node::PortMapState;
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

pub(crate) enum IgdTaskOutcome {
    Map {
        generation: u64,
        result: Result<Box<IgdLease>, MapFailure>,
    },
    Renew {
        generation: u64,
        result: Result<(), String>,
    },
}

pub(crate) enum IgdApplied {
    IgnoredStale,
    Mapped(SocketAddr),
    MapFailed(PortMapState),
    Renewed(SocketAddr),
    RenewalFailed {
        old_external: Option<SocketAddr>,
        reason: String,
    },
}

pub(crate) struct IgdSlot {
    generation: u64,
    lease: Option<IgdLease>,
    stale_unmap: Option<IgdLease>,
    in_flight: Option<JoinHandle<IgdTaskOutcome>>,
    remap_pending: bool,
    next_map_at: Instant,
    initial_done: bool,
    shutting_down: Arc<AtomicBool>,
}

impl IgdSlot {
    pub(crate) fn new(should_map: bool, now: Instant) -> IgdSlot {
        IgdSlot {
            generation: 1,
            lease: None,
            stale_unmap: None,
            in_flight: None,
            remap_pending: false,
            next_map_at: now,
            initial_done: !should_map,
            shutting_down: Arc::new(AtomicBool::new(false)),
        }
    }

    pub(crate) fn is_running(&self) -> bool {
        self.in_flight.is_some()
    }

    pub(crate) fn initial_done(&self) -> bool {
        self.initial_done
    }

    pub(crate) fn mapped_port(&self) -> Option<u16> {
        self.lease.as_ref().map(|lease| lease.external().port())
    }

    pub(crate) fn has_lease(&self) -> bool {
        self.lease.is_some()
    }

    #[cfg(test)]
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    #[cfg(test)]
    pub(crate) fn is_remap_pending(&self) -> bool {
        self.remap_pending
    }

    pub(crate) fn start_initial_map<P: DialPolicy>(
        &mut self,
        local_port: u16,
        policy: P,
        search_timeout: Duration,
        lease_seconds: u32,
    ) {
        let generation = self.generation;
        self.in_flight = Some(tokio::spawn(async move {
            let result = IgdLease::map_udp(local_port, &policy, search_timeout, lease_seconds)
                .await
                .map(Box::new);
            IgdTaskOutcome::Map { generation, result }
        }));
    }

    pub(crate) fn request_remap(&mut self, now: Instant, delay: Duration) {
        self.generation = self.generation.wrapping_add(1).max(1);
        let target = now + delay;
        if !self.remap_pending || target < self.next_map_at {
            self.next_map_at = target;
        }
        self.remap_pending = true;
    }

    pub(crate) fn maybe_start_remap<P: DialPolicy>(
        &mut self,
        local_port: u16,
        policy: P,
        search_timeout: Duration,
        lease_seconds: u32,
        unmap_timeout: Duration,
        now: Instant,
    ) -> Option<SocketAddr> {
        if self.in_flight.is_some() || !self.remap_pending || now < self.next_map_at {
            return None;
        }
        self.remap_pending = false;
        let prev = self.lease.take();
        let stale = self.stale_unmap.take();
        let removed = prev.as_ref().map(IgdLease::external);
        let generation = self.generation;
        let shutting_down = Arc::clone(&self.shutting_down);
        self.in_flight = Some(tokio::spawn(async move {
            if let Some(old) = stale {
                let _ = old.unmap(unmap_timeout).await;
            }
            if let Some(old) = prev {
                let _ = old.unmap(unmap_timeout).await;
            }
            if shutting_down.load(Ordering::Acquire) {
                return IgdTaskOutcome::Map {
                    generation,
                    result: Err(MapFailure::Unavailable("network is stopping".to_owned())),
                };
            }
            let result = IgdLease::map_udp(local_port, &policy, search_timeout, lease_seconds)
                .await
                .map(Box::new);
            IgdTaskOutcome::Map { generation, result }
        }));
        removed
    }

    pub(crate) fn maybe_start_renew(&mut self, deadline: Duration) {
        if self.in_flight.is_some() || self.remap_pending {
            return;
        }
        if let Some(lease) = self.lease.clone() {
            let generation = self.generation;
            self.in_flight = Some(tokio::spawn(async move {
                let result = lease.renew(deadline).await;
                IgdTaskOutcome::Renew { generation, result }
            }));
        }
    }

    pub(crate) async fn wait_in_flight(
        &mut self,
    ) -> Result<IgdTaskOutcome, tokio::task::JoinError> {
        match self.in_flight.as_mut() {
            Some(handle) => {
                let result = handle.await;
                self.in_flight = None;
                result
            }
            None => std::future::pending().await,
        }
    }

    pub(crate) fn apply_outcome(
        &mut self,
        outcome: Result<IgdTaskOutcome, String>,
        now: Instant,
        retry_interval: Duration,
        remap_cooldown: Duration,
    ) -> IgdApplied {
        self.initial_done = true;
        match outcome {
            Ok(IgdTaskOutcome::Map { generation, result }) => {
                if generation != self.generation {
                    if let Ok(stale_lease) = result {
                        self.stale_unmap = Some(*stale_lease);
                    }
                    return IgdApplied::IgnoredStale;
                }
                match result {
                    Ok(lease) => {
                        let external = lease.external();
                        self.lease = Some(*lease);
                        IgdApplied::Mapped(external)
                    }
                    Err(MapFailure::NonPublicExternal(ip)) => {
                        self.remap_pending = true;
                        self.next_map_at = now + retry_interval;
                        IgdApplied::MapFailed(PortMapState::NonPublicExternal(ip))
                    }
                    Err(MapFailure::Unavailable(reason)) => {
                        self.remap_pending = true;
                        self.next_map_at = now + retry_interval;
                        IgdApplied::MapFailed(PortMapState::Unavailable(reason))
                    }
                }
            }
            Ok(IgdTaskOutcome::Renew { generation, result }) => {
                if generation != self.generation {
                    return IgdApplied::IgnoredStale;
                }
                match result {
                    Ok(()) => match self.lease.as_ref() {
                        Some(lease) => IgdApplied::Renewed(lease.external()),
                        None => IgdApplied::IgnoredStale,
                    },
                    Err(reason) => {
                        let old_external = self.lease.as_ref().map(IgdLease::external);
                        self.request_remap(now, remap_cooldown);
                        IgdApplied::RenewalFailed {
                            old_external,
                            reason,
                        }
                    }
                }
            }
            Err(reason) => {
                self.remap_pending = true;
                self.next_map_at = now + retry_interval;
                IgdApplied::MapFailed(PortMapState::Unavailable(reason))
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn set_in_flight_for_test(&mut self, handle: JoinHandle<IgdTaskOutcome>) {
        self.in_flight = Some(handle);
    }

    pub(crate) async fn shutdown(mut self, unmap_timeout: Duration) -> Result<(), String> {
        self.shutting_down.store(true, Ordering::Release);
        let mut first_error = None;
        if let Some(handle) = self.in_flight.take() {
            match handle.await {
                Ok(IgdTaskOutcome::Map {
                    result: Ok(lease), ..
                }) => {
                    if let Some(prev) = self.lease.replace(*lease)
                        && let Err(error) = prev.unmap(unmap_timeout).await
                        && first_error.is_none()
                    {
                        first_error = Some(error);
                    }
                }
                Ok(_) => {}
                Err(error) => {
                    first_error = Some(format!("router port task failed during shutdown: {error}"));
                }
            }
        }
        if let Some(stale) = self.stale_unmap.take()
            && let Err(error) = stale.unmap(unmap_timeout).await
            && first_error.is_none()
        {
            first_error = Some(error);
        }
        if let Some(lease) = self.lease.take()
            && let Err(error) = lease.unmap(unmap_timeout).await
            && first_error.is_none()
        {
            first_error = Some(error);
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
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
