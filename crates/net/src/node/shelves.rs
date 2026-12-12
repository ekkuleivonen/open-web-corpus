use std::path::PathBuf;
use std::time::{Duration, Instant};

use owc_catalogue::disk::Folder;
use owc_catalogue::message::LIBRARIAN_MESSAGE;
use owc_catalogue::peer::{Calls, Next, PeerShelf, Request, ResultOfCall};
use owc_catalogue::{Librarian, Lists, PeerId, Settings, Time};
use owc_membership::unix_millis;
use tokio::sync::{mpsc, watch};
use tokio::task::{JoinHandle, JoinSet};

use super::{Command, NetClient, NetConfig};
use crate::work::{IncomingWork, MAX_WAITING, MAX_WORK_BODY_BYTES, WorkError, WorkMessage};

pub(super) struct Worker {
    pub(super) task: JoinHandle<()>,
    #[cfg(test)]
    pub(super) active: watch::Receiver<bool>,
}

struct Clock {
    start: Time,
    since: Instant,
}

impl Clock {
    fn at(&self, instant: Instant) -> Time {
        self.start
            .saturating_add(instant.duration_since(self.since).as_millis() as u64)
    }
}

pub(super) fn start(config: &mut NetConfig, me: PeerId, net: NetClient) -> Option<Worker> {
    if !config.run_shelves {
        return None;
    }
    let path = config.membership.dir.as_ref()?.join("whole-row");
    let (sender, lists) = mpsc::unbounded_channel();
    config.shelf_lists = Some(sender);
    let (sender, work) = mpsc::channel(MAX_WAITING);
    config.work_requests = Some(sender);
    let (status, _active) = watch::channel(false);
    let clock = Clock {
        start: unix_millis(),
        since: Instant::now(),
    };
    let task = tokio::task::spawn_blocking(move || {
        tokio::runtime::Handle::current().block_on(run(path, me, net, clock, lists, work, status));
    });
    Some(Worker {
        task,
        #[cfg(test)]
        active: _active,
    })
}

enum Done {
    Asked(PeerId, ResultOfCall),
    Reached(PeerId, bool),
}

fn message(body: Vec<u8>) -> WorkMessage {
    WorkMessage {
        kind: LIBRARIAN_MESSAGE,
        body,
        ..WorkMessage::default()
    }
}

async fn ask(net: NetClient, request: Request) -> Done {
    let result = net
        .ask_work(request.to, message(request.body), Duration::from_secs(10))
        .await;
    let outcome = match result {
        Err(WorkError::Busy(_)) => ResultOfCall::Busy,
        Err(WorkError::NotConnected) => ResultOfCall::NotConnected,
        Ok(answer) if answer.kind == LIBRARIAN_MESSAGE => {
            minicbor::decode(&answer.body).map_or(ResultOfCall::NoAnswer, ResultOfCall::Answer)
        }
        _ => ResultOfCall::NoAnswer,
    };
    Done::Asked(request.to, outcome)
}

async fn run(
    path: PathBuf,
    me: PeerId,
    net: NetClient,
    clock: Clock,
    mut lists: mpsc::UnboundedReceiver<Lists>,
    mut work: mpsc::Receiver<IncomingWork>,
    status: watch::Sender<bool>,
) {
    let now = || clock.at(Instant::now());
    let open = || Folder::open(&path);
    let Ok(has_folder) = path.try_exists() else {
        return;
    };
    let settings = Settings::default();
    let mut tick = tokio::time::interval(Duration::from_millis(settings.tick));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut shelf = PeerShelf::new(me, rand::random(), settings, MAX_WORK_BODY_BYTES);
    let mut calls = Calls::default();
    let mut tasks = JoinSet::new();
    loop {
        let requests = tokio::select! {
            biased;
            update = lists.recv() => {
                let Some(update) = update else { return };
                shelf.update(now(), update, has_folder, open)
            }
            _ = tick.tick() => shelf.tick(now()),
            Some(done) = tasks.join_next(), if !tasks.is_empty() => {
                match done {
                    Ok(Done::Asked(peer, result)) => match calls.result(now(), peer, result) {
                        Some(Next::CompareNotes) => { let _ = net.commands.send(Command::CompareNotes { target: peer }); }
                        Some(Next::Reach) => {
                            let net = net.clone();
                            tasks.spawn(async move { Done::Reached(peer, net.reach_peer(peer).await.is_ok()) });
                        }
                        None => ()
                    },
                    Ok(Done::Reached(peer, connected)) => calls.reached(now(), peer, connected),
                    Err(_) => ()
                }
                continue;
            }
            incoming = work.recv() => {
                let Some(incoming) = incoming else { return };
                if incoming.message.kind != LIBRARIAN_MESSAGE { continue; }
                let Ok((answer, requests)) = shelf.take(now(), incoming.peer, &incoming.message.body, open) else { return };
                let _ = incoming.answer(message(minicbor::to_vec(answer).expect("a librarian's answer encodes")));
                Ok(requests)
            }
        };
        let Ok(requests) = requests else { return };
        for request in requests {
            if calls.send(now(), request.to) {
                tasks.spawn(ask(net.clone(), request));
            }
        }
        let active = shelf.librarian().is_some_and(Librarian::is_active);
        status.send_if_modified(|old| std::mem::replace(old, active) != active);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elapsed_time_advances_the_starting_clock_across_a_second() {
        let since = Instant::now();
        let clock = Clock {
            start: 42_000,
            since,
        };
        let before = clock.at(since + Duration::from_millis(990));
        let after = clock.at(since + Duration::from_millis(1_010));
        assert_eq!(after.checked_sub(before), Some(20));
    }
}
