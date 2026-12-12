use std::fmt;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use futures::FutureExt;
use futures::future::BoxFuture;
use libp2p::Multiaddr;
use libp2p::core::Transport;
use libp2p::core::transport::{DialOpts, ListenerId, TransportError, TransportEvent};
use libp2p::multiaddr::Protocol;

pub(crate) trait DialPolicy: Send + Sync + Clone + Unpin + 'static {
    fn allows(&self, ip: IpAddr) -> bool;
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PublicOnly;

impl DialPolicy for PublicOnly {
    fn allows(&self, ip: IpAddr) -> bool {
        owc_address::is_public(ip)
    }
}

pub(crate) fn multiaddr_ip(addr: &Multiaddr) -> Option<IpAddr> {
    for protocol in addr.iter() {
        match protocol {
            Protocol::Ip4(ip) => return Some(IpAddr::V4(ip)),
            Protocol::Ip6(ip) => return Some(IpAddr::V6(ip)),
            Protocol::Dns(_) | Protocol::Dns4(_) | Protocol::Dns6(_) | Protocol::Dnsaddr(_) => {
                return None;
            }
            _ => {}
        }
    }
    None
}

#[derive(Debug)]
pub(crate) enum GatedError<E> {
    Refused(Multiaddr),
    Inner(E),
}

impl<E: fmt::Display> fmt::Display for GatedError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GatedError::Refused(addr) => write!(f, "address {addr} refused by dial policy"),
            GatedError::Inner(error) => error.fmt(f),
        }
    }
}

impl<E: std::error::Error + 'static> std::error::Error for GatedError<E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            GatedError::Refused(_) => None,
            GatedError::Inner(error) => Some(error),
        }
    }
}

pub(crate) struct GatedTransport<T, P> {
    inner: T,
    policy: P,
    refused: Arc<Mutex<Vec<Multiaddr>>>,
}

impl<T, P> GatedTransport<T, P> {
    pub(crate) fn new(inner: T, policy: P, refused: Arc<Mutex<Vec<Multiaddr>>>) -> Self {
        Self {
            inner,
            policy,
            refused,
        }
    }
}

impl<T, P> Transport for GatedTransport<T, P>
where
    T: Transport + Unpin,
    T::Output: Send + 'static,
    T::Error: Send + Sync + 'static,
    T::Dial: Send + 'static,
    T::ListenerUpgrade: Send + 'static,
    P: DialPolicy,
{
    type Output = T::Output;
    type Error = GatedError<T::Error>;
    type ListenerUpgrade = BoxFuture<'static, Result<Self::Output, Self::Error>>;
    type Dial = BoxFuture<'static, Result<Self::Output, Self::Error>>;

    fn listen_on(
        &mut self,
        id: ListenerId,
        addr: Multiaddr,
    ) -> Result<(), TransportError<Self::Error>> {
        self.inner
            .listen_on(id, addr)
            .map_err(|error| error.map(GatedError::Inner))
    }

    fn remove_listener(&mut self, id: ListenerId) -> bool {
        self.inner.remove_listener(id)
    }

    fn dial(
        &mut self,
        addr: Multiaddr,
        opts: DialOpts,
    ) -> Result<Self::Dial, TransportError<Self::Error>> {
        let allowed = multiaddr_ip(&addr).is_some_and(|ip| self.policy.allows(ip));
        if !allowed {
            if let Ok(mut list) = self.refused.lock()
                && list.len() < 1024
            {
                list.push(addr.clone());
            }
            return Err(TransportError::Other(GatedError::Refused(addr)));
        }
        let dial = self
            .inner
            .dial(addr, opts)
            .map_err(|error| error.map(GatedError::Inner))?;
        Ok(dial.map(|result| result.map_err(GatedError::Inner)).boxed())
    }

    fn poll(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<TransportEvent<Self::ListenerUpgrade, Self::Error>> {
        match Pin::new(&mut self.inner).poll(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(event) => Poll::Ready(
                event
                    .map_upgrade(|upgrade| {
                        upgrade
                            .map(|result| result.map_err(GatedError::Inner))
                            .boxed()
                    })
                    .map_err(GatedError::Inner),
            ),
        }
    }
}
