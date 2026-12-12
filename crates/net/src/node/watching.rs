use std::collections::HashMap;
use std::time::Duration;

use minicbor::bytes::ByteArray;
use owc_membership::{MAX_LIST_PEERS, Seen, WHOLE};
use rand::RngExt;
use rand::rngs::StdRng;
use tokio::sync::mpsc;
use tokio::time::{MissedTickBehavior, interval, timeout};

use super::NetClient;
use super::reliable::{There, WatchPlan};

const CHECKS_PER_SHIFT: f64 = 12.0;
const MOST_CHECKS_AT_ONCE: usize = 32;
const CHECK_TIMEOUT: Duration = Duration::from_secs(20);
const LOOK_EVERY: Duration = Duration::from_secs(1);

#[derive(Default)]
struct Tally {
    member: [u8; 32],
    asked: u32,
    answered: u32,
    open: u32,
    bandwidth: u64,
}

struct Checked {
    shift: u64,
    peer: [u8; 32],
    there: There,
}

pub(super) async fn check(client: &NetClient, peer: [u8; 32]) -> There {
    timeout(CHECK_TIMEOUT, async {
        if client.reach_by_announcement(peer).await.is_err() {
            return There::default();
        }
        client.ask_there(peer).await
    })
    .await
    .unwrap_or_default()
}

fn note_of(tallies: &HashMap<[u8; 32], Tally>) -> Vec<Seen> {
    let mut seen: Vec<Seen> = tallies
        .iter()
        .filter(|(_, tally)| tally.asked > 0)
        .map(|(peer, tally)| Seen {
            peer: ByteArray::from(*peer),
            member: ByteArray::from(tally.member),
            online: (u64::from(tally.answered) * u64::from(WHOLE) / u64::from(tally.asked)) as u32,
            bandwidth: tally.bandwidth,
            open: 2 * tally.open > tally.answered,
        })
        .collect();
    seen.sort_by(|a, b| b.online.cmp(&a.online).then_with(|| a.peer.cmp(&b.peer)));
    seen.truncate(MAX_LIST_PEERS);
    seen
}

pub(super) async fn run(client: NetClient) {
    let (checked_tx, mut checked_rx) = mpsc::unbounded_channel::<Checked>();
    let mut rng = rand::make_rng::<StdRng>();
    let mut look = interval(LOOK_EVERY);
    look.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut counting: Option<WatchPlan> = None;
    let mut tallies: HashMap<[u8; 32], Tally> = HashMap::new();
    let mut in_flight = 0usize;
    loop {
        tokio::select! {
            _ = look.tick() => {}
            Some(checked) = checked_rx.recv() => {
                in_flight = in_flight.saturating_sub(1);
                if counting.as_ref().is_some_and(|plan| plan.shift == checked.shift) {
                    let tally = tallies.entry(checked.peer).or_default();
                    tally.asked += 1;
                    if checked.there.answered {
                        tally.answered += 1;
                        tally.open += u32::from(checked.there.open);
                    }
                }
                continue;
            }
        }
        let Ok(plan) = client.watch_plan().await else {
            return;
        };
        let Some(plan) = plan else {
            continue;
        };
        if let Some(done) = counting.take_if(|done| done.shift != plan.shift) {
            if done.watcher {
                let seen = note_of(&tallies);
                let _ = client.publish_note(done.shift, done.list, seen).await;
            }
            tallies.clear();
        }
        if plan.watcher {
            let chance = CHECKS_PER_SHIFT * LOOK_EVERY.as_secs_f64() / plan.shift_secs as f64;
            let start = if plan.peers.is_empty() {
                0
            } else {
                rng.random_range(0..plan.peers.len())
            };
            for at in 0..plan.peers.len() {
                let peer = &plan.peers[(start + at) % plan.peers.len()];
                let tally = tallies.entry(peer.peer).or_default();
                tally.member = peer.member;
                tally.bandwidth = peer.bandwidth;
                if in_flight >= MOST_CHECKS_AT_ONCE || rng.random::<f64>() >= chance {
                    continue;
                }
                in_flight += 1;
                let client = client.clone();
                let checked_tx = checked_tx.clone();
                let (shift, target) = (plan.shift, peer.peer);
                tokio::spawn(async move {
                    let there = check(&client, target).await;
                    let _ = checked_tx.send(Checked {
                        shift,
                        peer: target,
                        there,
                    });
                });
            }
        }
        counting = Some(plan);
    }
}
