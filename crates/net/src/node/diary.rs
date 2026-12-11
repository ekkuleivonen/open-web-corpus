use std::collections::BTreeSet;
use std::time::Duration;

use libp2p::PeerId;
use owc_diary::{Diary, Line};

use super::{LoopState, PortMapState};
use crate::identity::{format_peer_id, owc_peer_id};
use crate::reach::Reach;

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
