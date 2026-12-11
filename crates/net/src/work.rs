use std::collections::HashMap;
use std::fmt;
use std::io;

use futures::prelude::*;
use libp2p::request_response::{Codec, InboundRequestId};
use libp2p::{PeerId, StreamProtocol};
use minicbor::{Decode, Encode};
use tokio::sync::mpsc;

use crate::state_proto::{read_framed, write_framed};

pub(crate) const WORK_PROTOCOL: StreamProtocol = StreamProtocol::new("/owc/work/1.0.0");
pub(crate) const WORK_VERSION: u32 = 1;
pub const MAX_WORK_FRAME_BYTES: usize = 1024 * 1024;
pub(crate) const MAX_WAITING_PER_PEER: usize = 16;
pub(crate) const MAX_WAITING: usize = 256;
pub(crate) const MAX_CONCURRENT_WORK_STREAMS: usize = 2 * MAX_WAITING_PER_PEER;

pub(crate) const WORK_ANSWERED: u32 = 1;
pub(crate) const WORK_BUSY: u32 = 2;
pub(crate) const WORK_REFUSED: u32 = 3;

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct WorkMessage {
    #[n(0)]
    pub crawl_request: Option<String>,
    #[n(1)]
    pub crawl: Option<String>,
    #[n(2)]
    pub lease: Option<String>,
    #[n(3)]
    pub kind: u32,
    #[cbor(n(4), with = "minicbor::bytes")]
    pub body: Vec<u8>,
}

impl WorkMessage {
    pub(crate) fn without_body(&self) -> WorkMessage {
        WorkMessage {
            crawl_request: self.crawl_request.clone(),
            crawl: self.crawl.clone(),
            lease: self.lease.clone(),
            kind: self.kind,
            body: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub(crate) struct WorkRequestFrame {
    #[n(0)]
    pub(crate) version: u32,
    #[n(1)]
    pub(crate) message: WorkMessage,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub(crate) struct WorkAnswerFrame {
    #[n(0)]
    pub(crate) version: u32,
    #[n(1)]
    pub(crate) status: u32,
    #[n(2)]
    pub(crate) message: Option<WorkMessage>,
    #[n(3)]
    pub(crate) problem: Option<String>,
}

impl WorkAnswerFrame {
    pub(crate) fn answered(message: WorkMessage) -> WorkAnswerFrame {
        WorkAnswerFrame {
            version: WORK_VERSION,
            status: WORK_ANSWERED,
            message: Some(message),
            problem: None,
        }
    }

    pub(crate) fn not_answered(status: u32, problem: &str) -> WorkAnswerFrame {
        WorkAnswerFrame {
            version: WORK_VERSION,
            status,
            message: None,
            problem: Some(problem.to_owned()),
        }
    }

    pub(crate) fn into_result(self) -> Result<WorkMessage, WorkError> {
        let problem = self.problem.unwrap_or_default();
        match (self.status, self.message) {
            (WORK_ANSWERED, Some(message)) => Ok(message),
            (WORK_BUSY, _) => Err(WorkError::Busy(problem)),
            (WORK_REFUSED, _) => Err(WorkError::Refused(problem)),
            _ => Err(WorkError::Failed(
                "the answer was not one this peer knows".to_owned(),
            )),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkError {
    NotConnected,
    Busy(String),
    Refused(String),
    TimedOut,
    Failed(String),
}

impl fmt::Display for WorkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WorkError::NotConnected => write!(f, "not connected to that peer"),
            WorkError::Busy(problem) => write!(f, "busy: {problem}"),
            WorkError::Refused(problem) => write!(f, "refused: {problem}"),
            WorkError::TimedOut => write!(f, "no answer in time"),
            WorkError::Failed(problem) => write!(f, "failed: {problem}"),
        }
    }
}

impl std::error::Error for WorkError {}

pub(crate) type Answers = mpsc::UnboundedSender<(InboundRequestId, Option<WorkMessage>)>;

#[derive(Debug)]
pub struct IncomingWork {
    pub peer: [u8; 32],
    pub member: [u8; 32],
    pub message: WorkMessage,
    answer: Answer,
}

#[derive(Debug)]
struct Answer {
    request: Option<InboundRequestId>,
    answers: Answers,
}

impl IncomingWork {
    pub(crate) fn new(
        peer: [u8; 32],
        member: [u8; 32],
        message: WorkMessage,
        request: InboundRequestId,
        answers: Answers,
    ) -> IncomingWork {
        IncomingWork {
            peer,
            member,
            message,
            answer: Answer {
                request: Some(request),
                answers,
            },
        }
    }

    pub fn answer(mut self, message: WorkMessage) {
        if let Some(request) = self.answer.request.take() {
            let _ = self.answer.answers.send((request, Some(message)));
        }
    }

    pub(crate) fn forget(mut self) {
        self.answer.request = None;
    }
}

impl Drop for Answer {
    fn drop(&mut self) {
        if let Some(request) = self.request.take() {
            let _ = self.answers.send((request, None));
        }
    }
}

#[derive(Default)]
pub(crate) struct WaitCounts {
    per_peer: HashMap<PeerId, usize>,
    total: usize,
}

impl WaitCounts {
    pub(crate) fn admit(&mut self, peer: PeerId) -> bool {
        let count = self.per_peer.get(&peer).copied().unwrap_or(0);
        if count >= MAX_WAITING_PER_PEER || self.total >= MAX_WAITING {
            return false;
        }
        self.per_peer.insert(peer, count + 1);
        self.total += 1;
        true
    }

    pub(crate) fn release(&mut self, peer: &PeerId) {
        if let Some(count) = self.per_peer.get_mut(peer) {
            *count -= 1;
            self.total -= 1;
            if *count == 0 {
                self.per_peer.remove(peer);
            }
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct WorkCodec;

impl Codec for WorkCodec {
    type Protocol = StreamProtocol;
    type Request = WorkRequestFrame;
    type Response = WorkAnswerFrame;

    async fn read_request<T>(
        &mut self,
        _protocol: &Self::Protocol,
        io: &mut T,
    ) -> io::Result<Self::Request>
    where
        T: AsyncRead + Unpin + Send,
    {
        read_framed(io, MAX_WORK_FRAME_BYTES).await
    }

    async fn read_response<T>(
        &mut self,
        _protocol: &Self::Protocol,
        io: &mut T,
    ) -> io::Result<Self::Response>
    where
        T: AsyncRead + Unpin + Send,
    {
        read_framed(io, MAX_WORK_FRAME_BYTES).await
    }

    async fn write_request<T>(
        &mut self,
        _protocol: &Self::Protocol,
        io: &mut T,
        req: Self::Request,
    ) -> io::Result<()>
    where
        T: AsyncWrite + Unpin + Send,
    {
        write_framed(io, &req, MAX_WORK_FRAME_BYTES).await
    }

    async fn write_response<T>(
        &mut self,
        _protocol: &Self::Protocol,
        io: &mut T,
        res: Self::Response,
    ) -> io::Result<()>
    where
        T: AsyncWrite + Unpin + Send,
    {
        write_framed(io, &res, MAX_WORK_FRAME_BYTES).await
    }
}

#[cfg(test)]
mod tests {
    use libp2p::PeerId;

    use super::{MAX_WAITING, MAX_WAITING_PER_PEER, WaitCounts};

    #[test]
    fn waiting_work_is_bounded_per_peer_and_in_total() {
        let mut counts = WaitCounts::default();
        let first = PeerId::random();
        for _ in 0..MAX_WAITING_PER_PEER {
            assert!(counts.admit(first));
        }
        assert!(!counts.admit(first));
        counts.release(&first);
        assert!(counts.admit(first));

        let mut admitted = MAX_WAITING_PER_PEER;
        while admitted < MAX_WAITING {
            assert!(counts.admit(PeerId::random()));
            admitted += 1;
        }
        let late = PeerId::random();
        assert!(!counts.admit(late));
        counts.release(&first);
        assert!(counts.admit(late));
    }
}
