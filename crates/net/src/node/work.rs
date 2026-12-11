use std::collections::HashMap;

use libp2p::PeerId;
use libp2p::request_response::{
    Event, InboundRequestId, Message, OutboundFailure, OutboundRequestId, ResponseChannel,
};
use libp2p::swarm::Swarm;
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

use super::diary::work_handled;
use super::{Behaviour, LoopState, NetConfig};
use crate::identity::wire_peer_id;
use crate::work::{
    Answers, IncomingWork, WORK_BUSY, WORK_REFUSED, WORK_VERSION, WaitCounts, WorkAnswerFrame,
    WorkError, WorkMessage, WorkRequestFrame,
};

pub(super) type WorkReply = oneshot::Sender<Result<WorkMessage, WorkError>>;
pub(super) type AnswersIn = mpsc::UnboundedReceiver<(InboundRequestId, Option<WorkMessage>)>;

pub(super) struct WorkDesk {
    holder: Option<mpsc::Sender<IncomingWork>>,
    answers: Answers,
    counts: WaitCounts,
    waiting: HashMap<InboundRequestId, Waiting>,
    asked: HashMap<OutboundRequestId, WorkReply>,
}

struct Waiting {
    peer: PeerId,
    channel: ResponseChannel<WorkAnswerFrame>,
    named: WorkMessage,
    since: Instant,
}

impl WorkDesk {
    pub(super) fn new(holder: Option<mpsc::Sender<IncomingWork>>) -> (WorkDesk, AnswersIn) {
        let (answers, answers_in) = mpsc::unbounded_channel();
        let desk = WorkDesk {
            holder,
            answers,
            counts: WaitCounts::default(),
            waiting: HashMap::new(),
            asked: HashMap::new(),
        };
        (desk, answers_in)
    }
}

pub(super) fn ask(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    target: [u8; 32],
    message: WorkMessage,
    reply: WorkReply,
) {
    match wire_peer_id(target) {
        Ok(peer) if state.membership.authenticated_peers.contains_key(&peer) => {
            send(swarm, state, peer, message, reply);
        }
        _ => {
            let _ = reply.send(Err(WorkError::NotConnected));
        }
    }
}

pub(super) fn send(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    peer: PeerId,
    message: WorkMessage,
    reply: WorkReply,
) {
    let request = WorkRequestFrame {
        version: WORK_VERSION,
        message,
    };
    let id = swarm.behaviour_mut().work.send_request(&peer, request);
    state.work.asked.insert(id, reply);
}

pub(super) fn on_event(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    event: Event<WorkRequestFrame, WorkAnswerFrame>,
) {
    match event {
        Event::Message {
            peer,
            connection_id,
            message:
                Message::Request {
                    request_id,
                    request,
                    channel,
                },
        } => {
            let from = if swarm.behaviour().probe.is_probe_connection(&connection_id) {
                None
            } else {
                state
                    .membership
                    .authenticated_peers
                    .get(&peer)
                    .map(|auth| (auth.owc_peer_id, auth.member_id))
            };
            take(
                swarm, state, config, peer, from, request_id, request, channel,
            );
        }
        Event::Message {
            message:
                Message::Response {
                    request_id,
                    response,
                },
            ..
        } => {
            if let Some(reply) = state.work.asked.remove(&request_id) {
                let _ = reply.send(response.into_result());
            }
        }
        Event::OutboundFailure {
            request_id, error, ..
        } => {
            if let Some(reply) = state.work.asked.remove(&request_id) {
                let _ = reply.send(Err(match error {
                    OutboundFailure::Timeout => WorkError::TimedOut,
                    other => WorkError::Failed(other.to_string()),
                }));
            }
        }
        Event::InboundFailure {
            request_id, error, ..
        } => {
            if let Some(waiting) = state.work.waiting.remove(&request_id) {
                state.work.counts.release(&waiting.peer);
                config.diary.write(work_handled(
                    &waiting.peer,
                    &waiting.named,
                    waiting.since.elapsed(),
                    Some(&error.to_string()),
                ));
            }
        }
        Event::ResponseSent { .. } => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn take(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    peer: PeerId,
    from: Option<([u8; 32], [u8; 32])>,
    request_id: InboundRequestId,
    request: WorkRequestFrame,
    channel: ResponseChannel<WorkAnswerFrame>,
) {
    let named = request.message.without_body();
    let turned_away = match from {
        None => Some((WORK_REFUSED, "peer is not authenticated")),
        Some(_) if request.version != WORK_VERSION => {
            Some((WORK_REFUSED, "unsupported work protocol version"))
        }
        Some(_) if !state.work.counts.admit(peer) => Some((WORK_BUSY, "too much work is waiting")),
        Some((owc_peer_id, member_id)) => match &state.work.holder {
            None => Some((WORK_BUSY, "this peer takes no work")),
            Some(holder) => match holder.try_send(IncomingWork::new(
                owc_peer_id,
                member_id,
                request.message,
                request_id,
                state.work.answers.clone(),
            )) {
                Ok(()) => None,
                Err(error) => {
                    let problem = match &error {
                        TrySendError::Full(_) => "too much work is waiting",
                        TrySendError::Closed(_) => "this peer takes no work",
                    };
                    error.into_inner().forget();
                    state.work.counts.release(&peer);
                    Some((WORK_BUSY, problem))
                }
            },
        },
    };
    match turned_away {
        None => {
            state.work.waiting.insert(
                request_id,
                Waiting {
                    peer,
                    channel,
                    named,
                    since: Instant::now(),
                },
            );
        }
        Some((status, problem)) => {
            let _ = swarm
                .behaviour_mut()
                .work
                .send_response(channel, WorkAnswerFrame::not_answered(status, problem));
            config.diary.write(work_handled(
                &peer,
                &named,
                std::time::Duration::ZERO,
                Some(problem),
            ));
        }
    }
}

pub(super) fn answer(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    request_id: InboundRequestId,
    message: Option<WorkMessage>,
) {
    let Some(waiting) = state.work.waiting.remove(&request_id) else {
        return;
    };
    state.work.counts.release(&waiting.peer);
    let (frame, mut problem) = match message {
        Some(message) => (WorkAnswerFrame::answered(message), None),
        None => (
            WorkAnswerFrame::not_answered(WORK_BUSY, "the work was not answered"),
            Some("the work was not answered"),
        ),
    };
    if swarm
        .behaviour_mut()
        .work
        .send_response(waiting.channel, frame)
        .is_err()
    {
        problem = Some("the asking peer is gone");
    }
    config.diary.write(work_handled(
        &waiting.peer,
        &waiting.named,
        waiting.since.elapsed(),
        problem,
    ));
}
