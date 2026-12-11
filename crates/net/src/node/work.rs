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
    AnswerItem, Ask, IncomingWork, MAX_ASKED, MAX_ASKED_PER_PEER, MAX_WAITING, WORK_BUSY,
    WORK_REFUSED, WORK_VERSION, WaitCounts, WorkAnswerFrame, WorkError, WorkMessage,
    WorkRequestFrame,
};

pub(super) type WorkReply = oneshot::Sender<Result<WorkMessage, WorkError>>;
pub(super) type AnswersIn = mpsc::Receiver<AnswerItem>;

pub(super) struct WorkDesk {
    holder: Option<mpsc::Sender<IncomingWork>>,
    answers: mpsc::Sender<AnswerItem>,
    counts: WaitCounts,
    open: HashMap<InboundRequestId, Open>,
    asked: HashMap<OutboundRequestId, Asked>,
}

struct Open {
    peer: PeerId,
    named: Option<WorkMessage>,
    since: Instant,
    state: OpenState,
}

enum OpenState {
    Waiting {
        channel: ResponseChannel<WorkAnswerFrame>,
        _asker: oneshot::Receiver<()>,
    },
    Answered {
        problem: Option<String>,
    },
}

struct Asked {
    peer: PeerId,
    reply: WorkReply,
}

impl WorkDesk {
    pub(super) fn new(holder: Option<mpsc::Sender<IncomingWork>>) -> (WorkDesk, AnswersIn) {
        let (answers, answers_in) = mpsc::channel(MAX_WAITING);
        let desk = WorkDesk {
            holder,
            answers,
            counts: WaitCounts::default(),
            open: HashMap::new(),
            asked: HashMap::new(),
        };
        (desk, answers_in)
    }

    pub(super) fn stop(&mut self) {
        for (_, asked) in self.asked.drain() {
            let _ = asked
                .reply
                .send(Err(WorkError::Failed("network is stopping".to_owned())));
        }
        self.open.clear();
    }

    pub(super) fn forget(&mut self, gone: impl Fn(&PeerId) -> bool, problem: &str) {
        for open in self.open.values_mut() {
            if gone(&open.peer) && matches!(open.state, OpenState::Waiting { .. }) {
                self.counts.release(&open.peer);
                open.state = OpenState::Answered {
                    problem: Some(problem.to_owned()),
                };
            }
        }
    }
}

pub(super) fn ask(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    target: [u8; 32],
    message: WorkMessage,
    asker_waits: oneshot::Receiver<()>,
    reply: WorkReply,
) {
    let peer = match wire_peer_id(target) {
        Ok(peer) if state.membership.authenticated_peers.contains_key(&peer) => peer,
        _ => {
            let _ = reply.send(Err(WorkError::NotConnected));
            return;
        }
    };
    let asked = &mut state.work.asked;
    asked.retain(|_, asked| !asked.reply.is_closed());
    let for_peer = asked.values().filter(|asked| asked.peer == peer).count();
    if for_peer >= MAX_ASKED_PER_PEER || asked.len() >= MAX_ASKED {
        let _ = reply.send(Err(WorkError::Busy(
            "too much work is being asked already".to_owned(),
        )));
        return;
    }
    let frame = WorkRequestFrame {
        version: WORK_VERSION,
        message,
    };
    send(swarm, state, peer, frame, asker_waits, reply);
}

pub(super) fn send(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    peer: PeerId,
    frame: WorkRequestFrame,
    asker_waits: oneshot::Receiver<()>,
    reply: WorkReply,
) {
    let ask = Ask {
        frame,
        asker_waits: Some(asker_waits),
    };
    let id = swarm.behaviour_mut().work.send_request(&peer, ask);
    state.work.asked.insert(id, Asked { peer, reply });
}

pub(super) fn on_event(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    event: Event<Ask, WorkAnswerFrame>,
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
            take(swarm, state, peer, from, request_id, request.frame, channel);
        }
        Event::Message {
            message:
                Message::Response {
                    request_id,
                    response,
                },
            ..
        } => {
            if let Some(asked) = state.work.asked.remove(&request_id) {
                let _ = asked.reply.send(response.into_result());
            }
        }
        Event::OutboundFailure {
            request_id, error, ..
        } => {
            if let Some(asked) = state.work.asked.remove(&request_id) {
                let _ = asked.reply.send(Err(match error {
                    OutboundFailure::Timeout => WorkError::TimedOut,
                    other => WorkError::Failed(other.to_string()),
                }));
            }
        }
        Event::InboundFailure {
            request_id, error, ..
        } => close(state, config, request_id, Some(error.to_string())),
        Event::ResponseSent { request_id, .. } => close(state, config, request_id, None),
    }
}

fn take(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    peer: PeerId,
    from: Option<([u8; 32], [u8; 32])>,
    request_id: InboundRequestId,
    frame: WorkRequestFrame,
    channel: ResponseChannel<WorkAnswerFrame>,
) {
    let Some((owc_peer_id, member_id)) = from else {
        return turn_away(
            swarm,
            state,
            (peer, None),
            request_id,
            channel,
            (WORK_REFUSED, "peer is not authenticated".to_owned()),
        );
    };
    if frame.version != WORK_VERSION {
        return turn_away(
            swarm,
            state,
            (peer, None),
            request_id,
            channel,
            (WORK_REFUSED, "unsupported work protocol version".to_owned()),
        );
    }
    if let Some(problem) = frame.message.problem() {
        return turn_away(
            swarm,
            state,
            (peer, None),
            request_id,
            channel,
            (WORK_REFUSED, problem),
        );
    }
    let named = Some(frame.message.without_body());
    let desk = &mut state.work;
    let Some(holder) = &desk.holder else {
        return turn_away(
            swarm,
            state,
            (peer, named),
            request_id,
            channel,
            (WORK_BUSY, "this peer takes no work".to_owned()),
        );
    };
    let permit = match desk.answers.clone().try_reserve_owned() {
        Ok(permit) if desk.counts.admit(peer) => permit,
        _ => {
            return turn_away(
                swarm,
                state,
                (peer, named),
                request_id,
                channel,
                (WORK_BUSY, "too much work is waiting".to_owned()),
            );
        }
    };
    let (asker, asker_waits) = oneshot::channel();
    let incoming = IncomingWork::new(
        owc_peer_id,
        member_id,
        frame.message,
        request_id,
        permit,
        asker,
    );
    match holder.try_send(incoming) {
        Ok(()) => {
            desk.open.insert(
                request_id,
                Open {
                    peer,
                    named,
                    since: Instant::now(),
                    state: OpenState::Waiting {
                        channel,
                        _asker: asker_waits,
                    },
                },
            );
        }
        Err(error) => {
            let problem = match &error {
                TrySendError::Full(_) => "too much work is waiting",
                TrySendError::Closed(_) => "this peer takes no work",
            };
            error.into_inner().forget();
            desk.counts.release(&peer);
            turn_away(
                swarm,
                state,
                (peer, named),
                request_id,
                channel,
                (WORK_BUSY, problem.to_owned()),
            );
        }
    }
}

fn turn_away(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    (peer, named): (PeerId, Option<WorkMessage>),
    request_id: InboundRequestId,
    channel: ResponseChannel<WorkAnswerFrame>,
    (status, problem): (u32, String),
) {
    let _ = swarm
        .behaviour_mut()
        .work
        .send_response(channel, WorkAnswerFrame::not_answered(status, &problem));
    state.work.open.insert(
        request_id,
        Open {
            peer,
            named,
            since: Instant::now(),
            state: OpenState::Answered {
                problem: Some(problem),
            },
        },
    );
}

pub(super) fn answer(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    (request_id, outcome): AnswerItem,
) {
    let desk = &mut state.work;
    let Some(open) = desk
        .open
        .get_mut(&request_id)
        .filter(|open| matches!(open.state, OpenState::Waiting { .. }))
    else {
        return;
    };
    let problem = outcome.as_ref().err().cloned();
    let OpenState::Waiting { channel, .. } = std::mem::replace(
        &mut open.state,
        OpenState::Answered {
            problem: problem.clone(),
        },
    ) else {
        return;
    };
    desk.counts.release(&open.peer);
    let frame = match outcome {
        Ok(message) => WorkAnswerFrame::answered(message),
        Err(problem) => WorkAnswerFrame::not_answered(WORK_BUSY, &problem),
    };
    let _ = swarm.behaviour_mut().work.send_response(channel, frame);
}

fn close(
    state: &mut LoopState,
    config: &NetConfig,
    request_id: InboundRequestId,
    failure: Option<String>,
) {
    let Some(open) = state.work.open.remove(&request_id) else {
        return;
    };
    let problem = match open.state {
        OpenState::Waiting { .. } => {
            state.work.counts.release(&open.peer);
            failure
        }
        OpenState::Answered { problem } => problem.or(failure),
    };
    config.diary.write(work_handled(
        &open.peer,
        open.named.as_ref(),
        open.since.elapsed(),
        problem.as_deref(),
    ));
}
