use std::collections::{HashMap, HashSet, VecDeque};
use std::convert::Infallible;
use std::io;
use std::task::{Context, Poll};
use std::time::Duration;

use futures::future::{BoxFuture, Ready, ready};
use futures::stream::FuturesUnordered;
use futures::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, FutureExt, StreamExt};
use libp2p::PeerId;
use libp2p::core::transport::PortUse;
use libp2p::core::upgrade::{InboundUpgrade, ReadyUpgrade, UpgradeInfo};
use libp2p::core::{Endpoint, Multiaddr};
use libp2p::swarm::handler::{
    ConnectionEvent, DialUpgradeError, FullyNegotiatedInbound, FullyNegotiatedOutbound,
    ListenUpgradeError,
};
use libp2p::swarm::{
    CloseConnection, ConnectionDenied, ConnectionHandler, ConnectionHandlerEvent, ConnectionId,
    FromSwarm, NetworkBehaviour, NotifyHandler, Stream, StreamProtocol, SubstreamProtocol, ToSwarm,
};
use minicbor::{Decode, Decoder, Encode};
use tokio::sync::oneshot;
use tokio::time::timeout;

pub(crate) const PROBE_REQUEST_PROTOCOL: StreamProtocol = StreamProtocol::new("/owc/probe/1.0.0");
pub(crate) const PROBE_DIALBACK_PROTOCOL: StreamProtocol =
    StreamProtocol::new("/owc/probe-dialback/1.0.0");
pub(crate) const PROBE_VERSION: u32 = 1;
pub(crate) const PROBE_OK: u32 = 1;
pub(crate) const PROBE_UNREACHABLE: u32 = 2;
pub(crate) const PROBE_PATH_MISMATCH: u32 = 3;
pub(crate) const PROBE_OVERLOADED: u32 = 4;
pub(crate) const PROBE_INVALID: u32 = 5;

const MAX_PROBE_FRAME_BYTES: usize = 512;
pub(crate) const MAX_INBOUND_CONNECTIONS: usize = 256;
pub(crate) const MAX_INBOUND_PER_PEER: usize = 4;
const MAX_INBOUND_STREAMS_PER_CONN: usize = 8;
const MAX_OUTBOUND_STREAMS_PER_CONN: usize = 8;
const OUTBOUND_PROBE_IO_TIMEOUT: Duration = Duration::from_secs(7);
const INBOUND_PROBE_IO_TIMEOUT: Duration = Duration::from_secs(6);
const DIALBACK_IO_TIMEOUT: Duration = Duration::from_secs(4);
const DIALBACK_EOF_WAIT: Duration = Duration::from_millis(250);
const DIALBACK_ACK_OK: u8 = 1;
const DIALBACK_ACK_REJECT: u8 = 0;

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub(crate) struct ProbeWireRequest {
    #[n(0)]
    pub(crate) version: u32,
    #[n(1)]
    pub(crate) addr: String,
    #[n(2)]
    #[cbor(with = "minicbor::bytes")]
    pub(crate) nonce: [u8; 8],
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub(crate) struct ProbeWireResponse {
    #[n(0)]
    pub(crate) version: u32,
    #[n(1)]
    pub(crate) status: u32,
    #[n(2)]
    pub(crate) message: Option<String>,
}

impl ProbeWireResponse {
    pub(crate) fn ok() -> ProbeWireResponse {
        ProbeWireResponse {
            version: PROBE_VERSION,
            status: PROBE_OK,
            message: None,
        }
    }

    pub(crate) fn error(status: u32, message: impl Into<String>) -> ProbeWireResponse {
        ProbeWireResponse {
            version: PROBE_VERSION,
            status,
            message: Some(message.into()),
        }
    }
}

#[derive(Debug)]
pub(crate) enum ProbeEvent {
    IncomingRequest {
        peer_id: PeerId,
        connection_id: ConnectionId,
        request: ProbeWireRequest,
        responder: oneshot::Sender<ProbeWireResponse>,
    },
    OutboundResult {
        op_id: u64,
        peer_id: PeerId,
        connection_id: ConnectionId,
        result: Result<ProbeWireResponse, String>,
    },
    IncomingDialBack {
        peer_id: PeerId,
        connection_id: ConnectionId,
        nonce: [u8; 8],
        responder: oneshot::Sender<bool>,
    },
}

pub(crate) struct PendingDialBack {
    nonce: [u8; 8],
    reply: oneshot::Sender<Result<(), String>>,
}

#[derive(Debug)]
pub(crate) enum HandlerIn {
    SendProbe {
        op_id: u64,
        request: ProbeWireRequest,
    },
    #[cfg(test)]
    SendDialBackOnExisting {
        nonce: [u8; 8],
        reply: oneshot::Sender<Result<(), String>>,
    },
}

#[derive(Debug)]
pub(crate) enum HandlerOut {
    IncomingRequest {
        request: ProbeWireRequest,
        responder: oneshot::Sender<ProbeWireResponse>,
    },
    OutboundResult {
        op_id: u64,
        result: Result<ProbeWireResponse, String>,
    },
    IncomingDialBack {
        nonce: [u8; 8],
        responder: oneshot::Sender<bool>,
    },
    DialBackCompleted,
    DialBackInboundDone,
    #[cfg(test)]
    ExistingDialBackDone,
}

enum HandlerRole {
    Inbound,
    NormalOutbound,
    DialBackOutbound,
}

pub(crate) struct OutboundProbeState {
    op_id: u64,
    request: ProbeWireRequest,
}

#[derive(Clone, Copy)]
pub(crate) enum ProbeInboundProtocol {
    Inbound,
    NormalOutbound,
    Denied,
}

pub(crate) enum NegotiatedInbound {
    Request(Stream),
    DialBack(Stream),
}

impl UpgradeInfo for ProbeInboundProtocol {
    type Info = StreamProtocol;
    type InfoIter = std::vec::IntoIter<StreamProtocol>;

    fn protocol_info(&self) -> Self::InfoIter {
        match self {
            ProbeInboundProtocol::Inbound => {
                vec![PROBE_REQUEST_PROTOCOL, PROBE_DIALBACK_PROTOCOL].into_iter()
            }
            ProbeInboundProtocol::NormalOutbound => vec![PROBE_REQUEST_PROTOCOL].into_iter(),
            ProbeInboundProtocol::Denied => Vec::new().into_iter(),
        }
    }
}

impl InboundUpgrade<Stream> for ProbeInboundProtocol {
    type Output = NegotiatedInbound;
    type Error = Infallible;
    type Future = Ready<Result<Self::Output, Self::Error>>;

    fn upgrade_inbound(self, socket: Stream, info: Self::Info) -> Self::Future {
        let negotiated = if info == PROBE_DIALBACK_PROTOCOL {
            NegotiatedInbound::DialBack(socket)
        } else {
            NegotiatedInbound::Request(socket)
        };
        ready(Ok(negotiated))
    }
}

type OutboundProtocolType = ReadyUpgrade<StreamProtocol>;

pub(crate) struct ProbeHandler {
    role: HandlerRole,
    pending_outbound_probes: VecDeque<OutboundProbeState>,
    pending_dialback_send: Option<PendingDialBack>,
    requested_dialback_send: Option<PendingDialBack>,
    #[cfg(test)]
    pending_existing_dialbacks: VecDeque<PendingDialBack>,
    in_flight_inbound: FuturesUnordered<BoxFuture<'static, Option<HandlerOut>>>,
    in_flight_outbound: FuturesUnordered<BoxFuture<'static, HandlerOut>>,
    in_flight_closers: FuturesUnordered<BoxFuture<'static, HandlerOut>>,
    queued_events: VecDeque<HandlerOut>,
}

impl ProbeHandler {
    fn inbound() -> ProbeHandler {
        ProbeHandler {
            role: HandlerRole::Inbound,
            pending_outbound_probes: VecDeque::new(),
            pending_dialback_send: None,
            requested_dialback_send: None,
            #[cfg(test)]
            pending_existing_dialbacks: VecDeque::new(),
            in_flight_inbound: FuturesUnordered::new(),
            in_flight_outbound: FuturesUnordered::new(),
            in_flight_closers: FuturesUnordered::new(),
            queued_events: VecDeque::new(),
        }
    }

    fn normal_outbound() -> ProbeHandler {
        ProbeHandler {
            role: HandlerRole::NormalOutbound,
            pending_outbound_probes: VecDeque::new(),
            pending_dialback_send: None,
            requested_dialback_send: None,
            #[cfg(test)]
            pending_existing_dialbacks: VecDeque::new(),
            in_flight_inbound: FuturesUnordered::new(),
            in_flight_outbound: FuturesUnordered::new(),
            in_flight_closers: FuturesUnordered::new(),
            queued_events: VecDeque::new(),
        }
    }

    fn dialback_outbound(task: PendingDialBack) -> ProbeHandler {
        ProbeHandler {
            role: HandlerRole::DialBackOutbound,
            pending_outbound_probes: VecDeque::new(),
            pending_dialback_send: Some(task),
            requested_dialback_send: None,
            #[cfg(test)]
            pending_existing_dialbacks: VecDeque::new(),
            in_flight_inbound: FuturesUnordered::new(),
            in_flight_outbound: FuturesUnordered::new(),
            in_flight_closers: FuturesUnordered::new(),
            queued_events: VecDeque::new(),
        }
    }

    fn fail_pending_dialback(&mut self, message: String) {
        if let Some(task) = self.pending_dialback_send.take() {
            let _ = task.reply.send(Err(message.clone()));
            self.queued_events.push_back(HandlerOut::DialBackCompleted);
        }
        if let Some(task) = self.requested_dialback_send.take() {
            let _ = task.reply.send(Err(message));
            self.queued_events.push_back(HandlerOut::DialBackCompleted);
        }
    }
}

pub(crate) enum OutboundOpenInfo {
    Probe(OutboundProbeState),
    DialBack,
    #[cfg(test)]
    ExistingDialBack(PendingDialBack),
}

impl ConnectionHandler for ProbeHandler {
    type FromBehaviour = HandlerIn;
    type ToBehaviour = HandlerOut;
    type InboundProtocol = ProbeInboundProtocol;
    type OutboundProtocol = OutboundProtocolType;
    type InboundOpenInfo = ();
    type OutboundOpenInfo = OutboundOpenInfo;

    fn listen_protocol(&self) -> SubstreamProtocol<Self::InboundProtocol> {
        let upgrade = match self.role {
            HandlerRole::Inbound => ProbeInboundProtocol::Inbound,
            HandlerRole::NormalOutbound => ProbeInboundProtocol::NormalOutbound,
            HandlerRole::DialBackOutbound => ProbeInboundProtocol::Denied,
        };
        SubstreamProtocol::new(upgrade, ())
    }

    fn on_behaviour_event(&mut self, event: Self::FromBehaviour) {
        match event {
            HandlerIn::SendProbe { op_id, request } => {
                if matches!(self.role, HandlerRole::DialBackOutbound) {
                    self.queued_events.push_back(HandlerOut::OutboundResult {
                        op_id,
                        result: Err("cannot send probe request on dialback connection".to_owned()),
                    });
                    return;
                }
                if self.pending_outbound_probes.len() + self.in_flight_outbound.len()
                    >= MAX_OUTBOUND_STREAMS_PER_CONN
                {
                    self.queued_events.push_back(HandlerOut::OutboundResult {
                        op_id,
                        result: Err("too many outbound probe streams on connection".to_owned()),
                    });
                    return;
                }
                self.pending_outbound_probes
                    .push_back(OutboundProbeState { op_id, request });
            }
            #[cfg(test)]
            HandlerIn::SendDialBackOnExisting { nonce, reply } => {
                self.pending_existing_dialbacks
                    .push_back(PendingDialBack { nonce, reply });
            }
        }
    }

    fn on_connection_event(
        &mut self,
        event: ConnectionEvent<
            Self::InboundProtocol,
            Self::OutboundProtocol,
            Self::InboundOpenInfo,
            Self::OutboundOpenInfo,
        >,
    ) {
        match event {
            ConnectionEvent::FullyNegotiatedInbound(FullyNegotiatedInbound {
                protocol, ..
            }) => {
                if self.in_flight_inbound.len() >= MAX_INBOUND_STREAMS_PER_CONN {
                    return;
                }
                match protocol {
                    NegotiatedInbound::Request(stream) => {
                        self.in_flight_inbound
                            .push(handle_inbound_probe_stream(stream).boxed());
                    }
                    NegotiatedInbound::DialBack(stream) => {
                        let (done_tx, done_rx) = oneshot::channel();
                        self.in_flight_inbound
                            .push(handle_inbound_dialback_stream(stream, done_tx).boxed());
                        self.in_flight_closers.push(
                            async move {
                                let _ = done_rx.await;
                                HandlerOut::DialBackInboundDone
                            }
                            .boxed(),
                        );
                    }
                }
            }
            ConnectionEvent::FullyNegotiatedOutbound(FullyNegotiatedOutbound {
                protocol,
                info,
            }) => match info {
                OutboundOpenInfo::Probe(state) => {
                    self.in_flight_outbound.push(
                        run_outbound_probe_stream(protocol, state.op_id, state.request).boxed(),
                    );
                }
                OutboundOpenInfo::DialBack => {
                    if let Some(task) = self.requested_dialback_send.take() {
                        self.in_flight_outbound
                            .push(run_outbound_dialback_stream(protocol, task, true).boxed());
                    }
                }
                #[cfg(test)]
                OutboundOpenInfo::ExistingDialBack(task) => {
                    self.in_flight_outbound
                        .push(run_outbound_dialback_stream(protocol, task, false).boxed());
                }
            },
            ConnectionEvent::DialUpgradeError(DialUpgradeError { info, error }) => match info {
                OutboundOpenInfo::Probe(state) => {
                    self.queued_events.push_back(HandlerOut::OutboundResult {
                        op_id: state.op_id,
                        result: Err(error.to_string()),
                    });
                }
                OutboundOpenInfo::DialBack => {
                    self.fail_pending_dialback(error.to_string());
                }
                #[cfg(test)]
                OutboundOpenInfo::ExistingDialBack(task) => {
                    let _ = task.reply.send(Err(error.to_string()));
                }
            },
            ConnectionEvent::ListenUpgradeError(ListenUpgradeError { .. }) => {}
            _ => {}
        }
    }

    fn poll(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<
        ConnectionHandlerEvent<Self::OutboundProtocol, Self::OutboundOpenInfo, Self::ToBehaviour>,
    > {
        if let Some(event) = self.queued_events.pop_front() {
            return Poll::Ready(ConnectionHandlerEvent::NotifyBehaviour(event));
        }

        if let Poll::Ready(Some(event)) = self.in_flight_outbound.poll_next_unpin(cx) {
            return Poll::Ready(ConnectionHandlerEvent::NotifyBehaviour(event));
        }

        while let Poll::Ready(Some(maybe_event)) = self.in_flight_inbound.poll_next_unpin(cx) {
            if let Some(event) = maybe_event {
                return Poll::Ready(ConnectionHandlerEvent::NotifyBehaviour(event));
            }
        }

        if let Poll::Ready(Some(event)) = self.in_flight_closers.poll_next_unpin(cx) {
            return Poll::Ready(ConnectionHandlerEvent::NotifyBehaviour(event));
        }

        if let Some(task) = self.pending_dialback_send.take() {
            self.requested_dialback_send = Some(task);
            return Poll::Ready(ConnectionHandlerEvent::OutboundSubstreamRequest {
                protocol: SubstreamProtocol::new(
                    ReadyUpgrade::new(PROBE_DIALBACK_PROTOCOL),
                    OutboundOpenInfo::DialBack,
                ),
            });
        }

        #[cfg(test)]
        if let Some(task) = self.pending_existing_dialbacks.pop_front() {
            return Poll::Ready(ConnectionHandlerEvent::OutboundSubstreamRequest {
                protocol: SubstreamProtocol::new(
                    ReadyUpgrade::new(PROBE_DIALBACK_PROTOCOL),
                    OutboundOpenInfo::ExistingDialBack(task),
                ),
            });
        }

        if let Some(state) = self.pending_outbound_probes.pop_front() {
            return Poll::Ready(ConnectionHandlerEvent::OutboundSubstreamRequest {
                protocol: SubstreamProtocol::new(
                    ReadyUpgrade::new(PROBE_REQUEST_PROTOCOL),
                    OutboundOpenInfo::Probe(state),
                ),
            });
        }

        Poll::Pending
    }
}

pub(crate) struct ProbeBehaviour {
    next_op_id: u64,
    pending_dialbacks: HashMap<ConnectionId, PendingDialBack>,
    active_dialback_outbound: HashSet<ConnectionId>,
    active_dialback_inbound: HashSet<ConnectionId>,
    inbound_connections: HashMap<ConnectionId, PeerId>,
    inbound_per_peer: HashMap<PeerId, usize>,
    queued: VecDeque<ToSwarm<ProbeEvent, HandlerIn>>,
}

impl ProbeBehaviour {
    pub(crate) fn new() -> ProbeBehaviour {
        ProbeBehaviour {
            next_op_id: 1,
            pending_dialbacks: HashMap::new(),
            active_dialback_outbound: HashSet::new(),
            active_dialback_inbound: HashSet::new(),
            inbound_connections: HashMap::new(),
            inbound_per_peer: HashMap::new(),
            queued: VecDeque::new(),
        }
    }

    pub(crate) fn send_probe(
        &mut self,
        peer_id: PeerId,
        connection_id: ConnectionId,
        addr: String,
        nonce: [u8; 8],
    ) -> u64 {
        let op_id = self.next_op_id;
        self.next_op_id = self.next_op_id.wrapping_add(1).max(1);
        self.queued.push_back(ToSwarm::NotifyHandler {
            peer_id,
            handler: NotifyHandler::One(connection_id),
            event: HandlerIn::SendProbe {
                op_id,
                request: ProbeWireRequest {
                    version: PROBE_VERSION,
                    addr,
                    nonce,
                },
            },
        });
        op_id
    }

    #[cfg(test)]
    pub(crate) fn send_dialback_on_existing(
        &mut self,
        peer_id: PeerId,
        connection_id: ConnectionId,
        nonce: [u8; 8],
        reply: oneshot::Sender<Result<(), String>>,
    ) {
        self.queued.push_back(ToSwarm::NotifyHandler {
            peer_id,
            handler: NotifyHandler::One(connection_id),
            event: HandlerIn::SendDialBackOnExisting { nonce, reply },
        });
    }

    pub(crate) fn register_dialback(
        &mut self,
        connection_id: ConnectionId,
        nonce: [u8; 8],
        reply: oneshot::Sender<Result<(), String>>,
    ) {
        self.active_dialback_outbound.insert(connection_id);
        self.pending_dialbacks
            .insert(connection_id, PendingDialBack { nonce, reply });
    }

    pub(crate) fn clear_failed_dial(&mut self, connection_id: ConnectionId) {
        self.active_dialback_outbound.remove(&connection_id);
        self.pending_dialbacks.remove(&connection_id);
    }

    pub(crate) fn cancel_dialback(&mut self, connection_id: ConnectionId, peer_id: PeerId) {
        if let Some(task) = self.pending_dialbacks.remove(&connection_id) {
            let _ = task.reply.send(Err("dialback cancelled".to_owned()));
        }
        if self.active_dialback_outbound.contains(&connection_id) {
            self.queued.push_back(ToSwarm::CloseConnection {
                peer_id,
                connection: CloseConnection::One(connection_id),
            });
        }
    }

    pub(crate) fn is_probe_connection(&self, connection_id: &ConnectionId) -> bool {
        self.is_dialback_outbound(connection_id)
            || self.active_dialback_inbound.contains(connection_id)
    }

    pub(crate) fn is_dialback_outbound(&self, connection_id: &ConnectionId) -> bool {
        self.active_dialback_outbound.contains(connection_id)
    }
}

impl NetworkBehaviour for ProbeBehaviour {
    type ConnectionHandler = ProbeHandler;
    type ToSwarm = ProbeEvent;

    fn handle_established_inbound_connection(
        &mut self,
        _: ConnectionId,
        peer: PeerId,
        _: &Multiaddr,
        _: &Multiaddr,
    ) -> Result<Self::ConnectionHandler, ConnectionDenied> {
        let per_peer = self.inbound_per_peer.get(&peer).copied().unwrap_or(0);
        if self.inbound_connections.len() >= MAX_INBOUND_CONNECTIONS
            || per_peer >= MAX_INBOUND_PER_PEER
        {
            return Err(ConnectionDenied::new(io::Error::other(
                "inbound connection limit reached",
            )));
        }
        Ok(ProbeHandler::inbound())
    }

    fn handle_established_outbound_connection(
        &mut self,
        connection_id: ConnectionId,
        _: PeerId,
        _: &Multiaddr,
        _: Endpoint,
        _: PortUse,
    ) -> Result<Self::ConnectionHandler, ConnectionDenied> {
        if let Some(task) = self.pending_dialbacks.remove(&connection_id) {
            return Ok(ProbeHandler::dialback_outbound(task));
        }
        if self.active_dialback_outbound.remove(&connection_id) {
            return Err(ConnectionDenied::new(io::Error::other(
                "dialback cancelled",
            )));
        }
        Ok(ProbeHandler::normal_outbound())
    }

    fn on_swarm_event(&mut self, event: FromSwarm) {
        match event {
            FromSwarm::ConnectionEstablished(established) => {
                if established.endpoint.is_listener()
                    && self
                        .inbound_connections
                        .insert(established.connection_id, established.peer_id)
                        .is_none()
                {
                    *self
                        .inbound_per_peer
                        .entry(established.peer_id)
                        .or_insert(0) += 1;
                }
            }
            FromSwarm::DialFailure(failure) => {
                self.active_dialback_outbound.remove(&failure.connection_id);
                if let Some(task) = self.pending_dialbacks.remove(&failure.connection_id) {
                    let _ = task.reply.send(Err(failure.error.to_string()));
                }
            }
            FromSwarm::ConnectionClosed(closed) => {
                self.active_dialback_outbound.remove(&closed.connection_id);
                self.active_dialback_inbound.remove(&closed.connection_id);
                if let Some(task) = self.pending_dialbacks.remove(&closed.connection_id) {
                    let _ = task
                        .reply
                        .send(Err("dialback connection closed".to_owned()));
                }
                if let Some(peer) = self.inbound_connections.remove(&closed.connection_id)
                    && let Some(count) = self.inbound_per_peer.get_mut(&peer)
                {
                    *count = count.saturating_sub(1);
                    if *count == 0 {
                        self.inbound_per_peer.remove(&peer);
                    }
                }
            }
            _ => {}
        }
    }

    fn on_connection_handler_event(
        &mut self,
        peer_id: PeerId,
        connection_id: ConnectionId,
        event: HandlerOut,
    ) {
        match event {
            HandlerOut::IncomingRequest { request, responder } => {
                self.queued
                    .push_back(ToSwarm::GenerateEvent(ProbeEvent::IncomingRequest {
                        peer_id,
                        connection_id,
                        request,
                        responder,
                    }));
            }
            HandlerOut::OutboundResult { op_id, result } => {
                self.queued
                    .push_back(ToSwarm::GenerateEvent(ProbeEvent::OutboundResult {
                        op_id,
                        peer_id,
                        connection_id,
                        result,
                    }));
            }
            HandlerOut::IncomingDialBack { nonce, responder } => {
                self.active_dialback_inbound.insert(connection_id);
                self.queued
                    .push_back(ToSwarm::GenerateEvent(ProbeEvent::IncomingDialBack {
                        peer_id,
                        connection_id,
                        nonce,
                        responder,
                    }));
            }
            HandlerOut::DialBackCompleted => {
                self.queued.push_back(ToSwarm::CloseConnection {
                    peer_id,
                    connection: CloseConnection::One(connection_id),
                });
            }
            HandlerOut::DialBackInboundDone => {
                self.queued.push_back(ToSwarm::CloseConnection {
                    peer_id,
                    connection: CloseConnection::One(connection_id),
                });
            }
            #[cfg(test)]
            HandlerOut::ExistingDialBackDone => {}
        }
    }

    fn poll(&mut self, _: &mut Context<'_>) -> Poll<ToSwarm<Self::ToSwarm, HandlerIn>> {
        if let Some(event) = self.queued.pop_front() {
            return Poll::Ready(event);
        }
        Poll::Pending
    }
}

async fn read_probe_cbor<T, R>(io: &mut R) -> io::Result<T>
where
    T: for<'b> Decode<'b, ()>,
    R: AsyncRead + Unpin,
{
    let mut header = [0u8; 4];
    io.read_exact(&mut header).await?;
    let length = u32::from_be_bytes(header) as usize;
    if length == 0 || length > MAX_PROBE_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("probe frame size {length} out of bounds"),
        ));
    }
    let mut buffer = vec![0u8; length];
    io.read_exact(&mut buffer).await?;
    let mut decoder = Decoder::new(&buffer);
    let value: T = decoder
        .decode()
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
    if decoder.position() != buffer.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "trailing bytes in probe frame",
        ));
    }
    Ok(value)
}

async fn write_probe_cbor<T, W>(io: &mut W, value: &T) -> io::Result<()>
where
    T: Encode<()>,
    W: AsyncWrite + Unpin,
{
    let bytes = minicbor::to_vec(value)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
    if bytes.is_empty() || bytes.len() > MAX_PROBE_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("encoded probe frame size {} out of bounds", bytes.len()),
        ));
    }
    let header = (bytes.len() as u32).to_be_bytes();
    io.write_all(&header).await?;
    io.write_all(&bytes).await?;
    io.flush().await
}

async fn run_outbound_probe_stream(
    mut stream: Stream,
    op_id: u64,
    request: ProbeWireRequest,
) -> HandlerOut {
    let outcome = timeout(OUTBOUND_PROBE_IO_TIMEOUT, async {
        write_probe_cbor(&mut stream, &request)
            .await
            .map_err(|error| error.to_string())?;
        let response: ProbeWireResponse = read_probe_cbor(&mut stream)
            .await
            .map_err(|error| error.to_string())?;
        let _ = stream.close().await;
        Ok(response)
    })
    .await;
    let result = match outcome {
        Ok(inner) => inner,
        Err(_) => Err("probe request stream timed out".to_owned()),
    };
    HandlerOut::OutboundResult { op_id, result }
}

async fn handle_inbound_probe_stream(mut stream: Stream) -> Option<HandlerOut> {
    let request: ProbeWireRequest =
        match timeout(INBOUND_PROBE_IO_TIMEOUT, read_probe_cbor(&mut stream)).await {
            Ok(Ok(req)) => req,
            _ => {
                let _ = stream.close().await;
                return None;
            }
        };
    let (tx, rx) = oneshot::channel();
    tokio::spawn(async move {
        let response = match timeout(INBOUND_PROBE_IO_TIMEOUT, rx).await {
            Ok(Ok(response)) => response,
            _ => ProbeWireResponse::error(PROBE_UNREACHABLE, "probe handler dropped"),
        };
        let _ = timeout(
            INBOUND_PROBE_IO_TIMEOUT,
            write_probe_cbor(&mut stream, &response),
        )
        .await;
        let _ = stream.close().await;
    });
    Some(HandlerOut::IncomingRequest {
        request,
        responder: tx,
    })
}

async fn run_outbound_dialback_stream(
    mut stream: Stream,
    task: PendingDialBack,
    close_connection: bool,
) -> HandlerOut {
    let outcome = timeout(DIALBACK_IO_TIMEOUT, async {
        stream
            .write_all(&task.nonce)
            .await
            .map_err(|error| error.to_string())?;
        stream.flush().await.map_err(|error| error.to_string())?;
        let mut ack = [0u8; 1];
        stream
            .read_exact(&mut ack)
            .await
            .map_err(|error| error.to_string())?;
        let _ = stream.close().await;
        if ack[0] == DIALBACK_ACK_OK {
            Ok(())
        } else {
            Err("peer rejected probe dialback nonce".to_owned())
        }
    })
    .await;
    let result = match outcome {
        Ok(inner) => inner,
        Err(_) => Err("probe dialback stream timed out".to_owned()),
    };
    let _ = task.reply.send(result);
    if close_connection {
        HandlerOut::DialBackCompleted
    } else {
        #[cfg(test)]
        {
            HandlerOut::ExistingDialBackDone
        }
        #[cfg(not(test))]
        {
            HandlerOut::DialBackCompleted
        }
    }
}

async fn handle_inbound_dialback_stream(
    mut stream: Stream,
    done: oneshot::Sender<()>,
) -> Option<HandlerOut> {
    let mut nonce = [0u8; 8];
    if !matches!(
        timeout(DIALBACK_IO_TIMEOUT, stream.read_exact(&mut nonce)).await,
        Ok(Ok(()))
    ) {
        let _ = stream.close().await;
        let _ = done.send(());
        return None;
    }
    let (tx, rx) = oneshot::channel();
    tokio::spawn(async move {
        let accepted = matches!(timeout(DIALBACK_IO_TIMEOUT, rx).await, Ok(Ok(true)));
        let byte = if accepted {
            DIALBACK_ACK_OK
        } else {
            DIALBACK_ACK_REJECT
        };
        let _ = timeout(DIALBACK_IO_TIMEOUT, stream.write_all(&[byte])).await;
        let _ = timeout(DIALBACK_IO_TIMEOUT, stream.flush()).await;
        let _ = stream.close().await;
        let mut eof = [0u8; 1];
        let _ = timeout(DIALBACK_EOF_WAIT, stream.read(&mut eof)).await;
        let _ = done.send(());
    });
    Some(HandlerOut::IncomingDialBack {
        nonce,
        responder: tx,
    })
}
