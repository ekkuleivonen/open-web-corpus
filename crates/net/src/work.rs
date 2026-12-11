use std::collections::HashMap;
use std::fmt;
use std::io;
use std::time::Duration;

use futures::prelude::*;
use libp2p::request_response::{Codec, InboundRequestId};
use libp2p::{PeerId, StreamProtocol};
use minicbor::{Decode, Encode};
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;

use crate::frame::{read_framed, write_framed};

pub(crate) const WORK_PROTOCOL: StreamProtocol = StreamProtocol::new("/owc/work/1.0.0");
pub(crate) const WORK_VERSION: u32 = 1;
pub const MAX_WORK_BODY_BYTES: usize = 1024 * 1024;
pub const MAX_WORK_ID_BYTES: usize = 64;
pub(crate) const MAX_WORK_FRAME_BYTES: usize = MAX_WORK_BODY_BYTES + 1024;
pub(crate) const MAX_WAITING_PER_PEER: usize = 8;
pub(crate) const MAX_WAITING: usize = 256;
pub(crate) const MAX_ASKED_PER_PEER: usize = 8;
pub(crate) const MAX_ASKED: usize = 256;
pub(crate) const MAX_CONCURRENT_WORK_STREAMS: usize = MAX_WAITING_PER_PEER + MAX_ASKED_PER_PEER;
pub(crate) const WORK_READ_TIMEOUT: Duration = Duration::from_secs(10);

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

    pub(crate) fn problem(&self) -> Option<String> {
        let ids = [&self.crawl_request, &self.crawl, &self.lease];
        if ids
            .into_iter()
            .flatten()
            .any(|id| id.len() > MAX_WORK_ID_BYTES)
        {
            return Some(format!("an id is longer than {MAX_WORK_ID_BYTES} bytes"));
        }
        if self.body.len() > MAX_WORK_BODY_BYTES {
            return Some(format!(
                "the body is larger than {MAX_WORK_BODY_BYTES} bytes"
            ));
        }
        None
    }
}

#[derive(Debug)]
pub(crate) struct Ask {
    pub(crate) frame: WorkRequestFrame,
    pub(crate) asker_waits: Option<oneshot::Receiver<()>>,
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
        if self.version != WORK_VERSION {
            return Err(WorkError::Failed(
                "unsupported work protocol version".to_owned(),
            ));
        }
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

pub(crate) type AnswerItem = (InboundRequestId, Result<WorkMessage, String>);
pub(crate) type AnswerPermit = mpsc::OwnedPermit<AnswerItem>;

#[derive(Debug)]
pub struct IncomingWork {
    pub peer: [u8; 32],
    pub member: [u8; 32],
    pub message: WorkMessage,
    answer: Answer,
}

#[derive(Debug)]
struct Answer {
    request: InboundRequestId,
    permit: Option<AnswerPermit>,
    asker: oneshot::Sender<()>,
}

impl Answer {
    fn send(&mut self, outcome: Result<WorkMessage, String>) {
        if let Some(permit) = self.permit.take()
            && !self.asker.is_closed()
        {
            permit.send((self.request, outcome));
        }
    }
}

impl Drop for Answer {
    fn drop(&mut self) {
        self.send(Err("the work was not answered".to_owned()));
    }
}

impl IncomingWork {
    pub(crate) fn new(
        peer: [u8; 32],
        member: [u8; 32],
        message: WorkMessage,
        request: InboundRequestId,
        permit: AnswerPermit,
        asker: oneshot::Sender<()>,
    ) -> IncomingWork {
        IncomingWork {
            peer,
            member,
            message,
            answer: Answer {
                request,
                permit: Some(permit),
                asker,
            },
        }
    }

    pub async fn gone(&mut self) {
        self.answer.asker.closed().await;
    }

    pub fn answer(mut self, message: WorkMessage) -> Result<(), String> {
        match message.problem() {
            None => {
                self.answer.send(Ok(message));
                Ok(())
            }
            Some(problem) => {
                self.answer.send(Err(problem.clone()));
                Err(problem)
            }
        }
    }

    pub(crate) fn forget(mut self) {
        self.answer.permit = None;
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

#[derive(Default)]
pub(crate) struct WorkCodec {
    asker_waits: Option<oneshot::Receiver<()>>,
}

impl Clone for WorkCodec {
    fn clone(&self) -> WorkCodec {
        WorkCodec::default()
    }
}

impl WorkCodec {
    async fn while_asker_waits<F, R>(&mut self, work: F) -> io::Result<R>
    where
        F: Future<Output = io::Result<R>>,
    {
        let Some(asker_waits) = self.asker_waits.as_mut() else {
            return work.await;
        };
        tokio::select! {
            biased;
            _ = asker_waits => Err(io::Error::other("the asker stopped waiting")),
            result = work => result,
        }
    }
}

impl Codec for WorkCodec {
    type Protocol = StreamProtocol;
    type Request = Ask;
    type Response = WorkAnswerFrame;

    async fn read_request<T>(
        &mut self,
        _protocol: &Self::Protocol,
        io: &mut T,
    ) -> io::Result<Self::Request>
    where
        T: AsyncRead + Unpin + Send,
    {
        match timeout(WORK_READ_TIMEOUT, read_framed(io, MAX_WORK_FRAME_BYTES)).await {
            Ok(frame) => Ok(Ask {
                frame: frame?,
                asker_waits: None,
            }),
            Err(_) => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the work request did not arrive in time",
            )),
        }
    }

    async fn read_response<T>(
        &mut self,
        _protocol: &Self::Protocol,
        io: &mut T,
    ) -> io::Result<Self::Response>
    where
        T: AsyncRead + Unpin + Send,
    {
        self.while_asker_waits(read_framed(io, MAX_WORK_FRAME_BYTES))
            .await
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
        self.asker_waits = req.asker_waits;
        self.while_asker_waits(write_framed(io, &req.frame, MAX_WORK_FRAME_BYTES))
            .await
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

    use super::{
        MAX_WAITING, MAX_WAITING_PER_PEER, WORK_VERSION, WaitCounts, WorkAnswerFrame, WorkError,
        WorkMessage,
    };

    #[test]
    fn an_answer_of_another_version_is_not_taken() {
        let mut answer = WorkAnswerFrame::answered(WorkMessage::default());
        assert_eq!(answer.clone().into_result(), Ok(WorkMessage::default()));
        answer.version = WORK_VERSION + 1;
        assert!(matches!(answer.into_result(), Err(WorkError::Failed(_))));
    }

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
