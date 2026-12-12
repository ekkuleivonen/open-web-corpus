use std::collections::BTreeSet;
use std::time::Duration;

use libp2p::PeerId;
use owc_diary::{Diary, Line};

use super::{LoopState, PortMapState};
use crate::identity::{format_peer_id, owc_peer_id};
use crate::membership::PendingStateOp;
use crate::reach::Reach;
use crate::state_proto::STATE_RESP_ITEMS;
use crate::work::{WorkError, WorkMessage};

pub(super) struct Seen {
    reach: [Reach; 3],
    port_map: PortMapState,
    lines: BTreeSet<PeerId>,
    held: BTreeSet<PeerId>,
}

impl Seen {
    pub(super) fn new() -> Seen {
        Seen {
            reach: [Reach::Unknown; 3],
            port_map: PortMapState::NotAttempted,
            lines: BTreeSet::new(),
            held: BTreeSet::new(),
        }
    }

    pub(super) fn note(&mut self, state: &LoopState, diary: &Diary) {
        let reach = [state.reach, state.family_reach.v4, state.family_reach.v6];
        if reach != self.reach {
            diary.write(
                Line::new("reach_changed")
                    .text("reach", reach[0].as_str())
                    .text("ipv4", reach[1].as_str())
                    .text("ipv6", reach[2].as_str()),
            );
            self.reach = reach;
        }
        if state.port_map != self.port_map {
            let line = Line::new("port_map_changed").text(
                "port_map",
                state.port_map.status_tag().as_deref().unwrap_or("none"),
            );
            diary.write(match &state.port_map {
                PortMapState::Mapped(address) => line.text("address", address),
                _ => line,
            });
            self.port_map = state.port_map.clone();
        }
        if !self.lines.iter().eq(state.active_lines.keys()) {
            let now = state.active_lines.keys().copied().collect();
            changes(diary, "line", "holder", &self.lines, &now);
            self.lines = now;
        }
        if self.held.len() != state.held_lines.len()
            || !state.held_lines.keys().all(|peer| self.held.contains(peer))
        {
            let now = state.held_lines.keys().copied().collect();
            changes(diary, "held_line", "for", &self.held, &now);
            self.held = now;
        }
    }
}

fn changes(diary: &Diary, what: &str, key: &str, was: &BTreeSet<PeerId>, now: &BTreeSet<PeerId>) {
    for peer in now.difference(was) {
        diary.write(Line::new(&format!("{what}_made")).text(key, peer_text(peer)));
    }
    for peer in was.difference(now) {
        diary.write(Line::new(&format!("{what}_lost")).text(key, peer_text(peer)));
    }
}

pub(super) fn peer_text(peer: &PeerId) -> String {
    owc_peer_id(peer).map_or_else(|| peer.to_string(), |id| format_peer_id(&id))
}

pub(super) fn direct_try(
    what: &str,
    target: &[u8; 32],
    via: &libp2p::Multiaddr,
    took: Duration,
    problem: Option<String>,
) -> Line {
    let line = Line::new(what)
        .text("peer", format_peer_id(target))
        .text("via", via);
    match problem {
        Some(problem) => line.text("problem", problem),
        None => line,
    }
    .took(took)
}

pub(super) fn state_part(op: &PendingStateOp) -> Option<(&'static str, PeerId)> {
    match op {
        PendingStateOp::Summary { peer } => Some(("summary", *peer)),
        PendingStateOp::Records { peer, .. } => Some(("records", *peer)),
        PendingStateOp::Removals { peer } => Some(("removals", *peer)),
        PendingStateOp::Members { peer } => Some(("members", *peer)),
        PendingStateOp::Requests { peer } => Some(("access_requests", *peer)),
        PendingStateOp::Numbers { peer, .. } => Some(("announcement_numbers", *peer)),
        PendingStateOp::Fetch { peer, .. } => Some(("announcements", *peer)),
        PendingStateOp::NoteIds { peer } => Some(("note_ids", *peer)),
        PendingStateOp::Notes { peer, .. } => Some(("notes", *peer)),
        PendingStateOp::Restart { peer } => Some(("restart_list", *peer)),
        PendingStateOp::Base { peer, .. } => Some(("list", *peer)),
        PendingStateOp::Fixed { peer, .. } => Some(("fixed_list", *peer)),
        PendingStateOp::Neighbour { .. }
        | PendingStateOp::LetGo
        | PendingStateOp::Push
        | PendingStateOp::There { .. } => None,
    }
}

pub(super) fn items_problem(kind: u32, rejected: usize) -> Option<String> {
    if kind != STATE_RESP_ITEMS {
        Some("the answer was not the kind asked for".to_owned())
    } else if rejected > 0 {
        Some(format!("{rejected} of what came could not be verified"))
    } else {
        None
    }
}

pub(super) fn state_answer(
    peer: &PeerId,
    part: &str,
    took: Duration,
    problem: Option<String>,
) -> Line {
    let line = match problem {
        Some(problem) => Line::new("state_sync_failed").text("problem", problem),
        None => Line::new("state_fetched"),
    };
    line.text("peer", peer_text(peer))
        .text("part", part)
        .took(took)
}

fn work(
    what: &str,
    peer: String,
    named: Option<&WorkMessage>,
    took: Duration,
    problem: Option<&str>,
) -> Line {
    let mut line = Line::new(what).text("peer", peer);
    if let Some(named) = named {
        line = line.number("kind", u64::from(named.kind));
        for (key, id) in [
            ("crawl_request", &named.crawl_request),
            ("crawl", &named.crawl),
            ("lease", &named.lease),
        ] {
            if let Some(id) = id {
                line = line.text(key, id);
            }
        }
    }
    match problem {
        Some(problem) => line.text("problem", problem),
        None => line,
    }
    .took(took)
}

pub(super) fn work_asked(
    target: &[u8; 32],
    named: Option<&WorkMessage>,
    took: Duration,
    result: &Result<WorkMessage, WorkError>,
) -> Line {
    let (what, problem) = match result {
        Ok(_) => ("work_answered", None),
        Err(WorkError::TimedOut) => ("work_timed_out", None),
        Err(error @ (WorkError::Busy(_) | WorkError::Refused(_))) => {
            ("work_refused", Some(error.to_string()))
        }
        Err(error) => ("work_failed", Some(error.to_string())),
    };
    work(
        what,
        format_peer_id(target),
        named,
        took,
        problem.as_deref(),
    )
}

pub(super) fn work_handled(
    peer: &PeerId,
    named: Option<&WorkMessage>,
    took: Duration,
    problem: Option<&str>,
) -> Line {
    work("work_handled", peer_text(peer), named, took, problem)
}

#[cfg(test)]
mod tests {
    use owc_membership::{
        MemberKey, NetworkSettings, NetworkState, SignedEnvelope, SignedMemberApproval,
        SignedNetworkRecord,
    };

    use super::items_problem;
    use crate::membership::{MembershipRuntime, NetMembershipConfig};
    use crate::state_proto::{STATE_RESP_ITEMS, STATE_RESP_SUMMARY};

    #[test]
    fn an_answer_of_the_wrong_kind_or_that_cannot_be_verified_is_not_fetched() {
        let owner = MemberKey::from_secret([0xA5; 32]);
        let genesis =
            SignedNetworkRecord::sign_genesis(NetworkSettings::default_for("test-net"), &owner)
                .unwrap();
        let approval = SignedMemberApproval::sign(genesis.network_id(), owner.public(), 1, &owner);
        let state = NetworkState::from_genesis(genesis, approval.clone()).unwrap();
        let mut membership = MembershipRuntime::new(
            NetMembershipConfig {
                dir: None,
                member_key: owner,
                pass: None,
                pending_request: None,
                seeds: Vec::new(),
                state,
                fetch_full_state: false,
            },
            owc_membership::MAX_ANNOUNCEMENTS,
            Vec::new(),
        );
        let known = approval.envelope().clone();
        let forged = SignedEnvelope {
            payload: known.payload.clone(),
            signature: [0; 64].into(),
        };
        let (_, rejected) = membership.apply_approval_envelopes(&[known]);
        assert_eq!(items_problem(STATE_RESP_ITEMS, rejected), None);
        let (_, rejected) = membership.apply_approval_envelopes(std::slice::from_ref(&forged));
        assert!(items_problem(STATE_RESP_ITEMS, rejected).is_some());
        let (_, rejected) = membership.apply_removal_envelopes(std::slice::from_ref(&forged));
        assert!(items_problem(STATE_RESP_ITEMS, rejected).is_some());
        let (_, rejected) = membership.apply_request_envelopes(&[forged]);
        assert!(items_problem(STATE_RESP_ITEMS, rejected).is_some());
        assert!(items_problem(STATE_RESP_SUMMARY, 0).is_some());
    }
}
