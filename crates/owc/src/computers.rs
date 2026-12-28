use std::io::{self, IsTerminal};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use owc::Limits;
use owc::display::{Theme, short_id, write_stderr, write_stdout};
use owc::network::{Membership, Network};
use owc_control::fleet::{Handover, HandoverRequest, Reply};
use owc_control::remote::{self, Check, Computer, Direction, Peer, PeerState, Preparation, Remote};
use owc_control::{Client, peer_dir};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::time::{Instant, sleep, timeout};
use zeroize::Zeroizing;

use super::{replace, setup::Start, setup::ask_confirm};

const LIMIT: Duration = Duration::from_secs(600);
const STALLED: Duration = Duration::from_secs(60);
const OLDER: &str = "That computer has an older OWC. Update it, then remove it.";

#[derive(Clone, Copy, PartialEq, clap::ValueEnum)]
enum Keep {
    Mine,
    Theirs,
}

#[derive(clap::Args)]
pub struct Add {
    #[arg(help = "SSH alias, user@computer or ssh://user@computer:port")]
    destination: String,
    #[arg(
        long,
        value_enum,
        help = "Which network to keep when both computers share one with others"
    )]
    keep: Option<Keep>,
    #[arg(long, help = "Move the computer even if pages would be lost")]
    discard: bool,
    #[arg(long, hide = true, conflicts_with = "reviewed")]
    review: bool,
    #[arg(long, hide = true)]
    reviewed: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Review {
    #[serde(flatten)]
    check: Check,
    direction: Direction,
    #[serde(skip_serializing_if = "Option::is_none")]
    suggested_name: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Reviewed {
    computer: Computer,
    peer_id: Option<String>,
    network_name: Option<String>,
}

async fn here(folder: &Path) -> Result<(Peer, bool), String> {
    let (saved, _) = Membership::load(folder)?;
    let info = Client::connect(folder)
        .await
        .map_err(|e| e.to_string())?
        .check_target()
        .await
        .map_err(|e| e.to_string())?;
    if info.peer_id != saved.peer.to_string() || info.removed.contains(&info.peer_id) {
        return Err("This computer’s peer changed. Try again.".into());
    }
    let can_name = saved.solo || info.can_rename;
    let peer = Peer {
        fleet_id: Some(info.fleet_id),
        network_id: info.network_id,
        name: info.name,
        peer_id: info.peer_id,
        state: PeerState::Running,
        solo: saved.solo,
        fleet_ids: info.fleet_ids,
        removed: info.removed,
        moving: info.moving,
    };
    Ok((peer, can_name))
}

async fn owc_there(ssh: &str, args: &str) -> Result<(Zeroizing<Vec<u8>>, Option<String>), String> {
    let output = remote::remote_command(ssh)?
        .arg(format!(
            r#"exec "$HOME/.local/bin/owc" --data "$HOME/.local/share/owc" {args}"#
        ))
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|e| e.to_string())?;
    let stdout = Zeroizing::new(output.stdout);
    let message = String::from_utf8_lossy(&output.stderr);
    if output.status.success() {
        let notice = owc_control::service::extract_service_notice(&message);
        return Ok((stdout, notice));
    }
    Err(match message.trim() {
        "" => remote::LOST.to_owned(),
        message => message.trim_start_matches("owc: ").to_owned(),
    })
}

impl Add {
    fn step(&self, step: &str) {
        if self.reviewed.is_some() {
            write_stdout(&json!({ "step": step }).to_string());
        }
    }

    fn notice(&self, notice: Option<String>) {
        let Some(notice) = notice else {
            return;
        };
        let text = format!("On {}: {notice}", self.destination);
        if self.reviewed.is_some() {
            write_stdout(&json!({ "step": "notice", "message": text }).to_string());
        } else {
            write_stderr(&text);
        }
    }

    async fn look(&self, here: &Peer, can_name: bool) -> Result<Review, String> {
        let check = remote::check_remote(self.destination.clone()).await?;
        let direction = match &check.peer {
            Some(there) if here.removed.contains(&there.peer_id) => Direction::Here,
            there => remote::direction(here, there.as_ref())?,
        };
        let suggested_name = (self.review && can_name && direction == Direction::Here).then(|| {
            here.name
                .clone()
                .or_else(owc_control::suggested_network_name)
                .unwrap_or_default()
        });
        Ok(Review {
            check,
            direction,
            suggested_name,
        })
    }

    pub async fn run(self, data: &Path) -> Result<Option<String>, String> {
        if !self.review && self.reviewed.is_none() && !io::stderr().is_terminal() {
            return Err("Use a terminal to review the computer before adding it.".into());
        }
        let folder = peer_dir(data);
        let (mine, can_name) = here(&folder).await?;
        let review = self.look(&mine, can_name).await?;
        if self.review {
            return serde_json::to_string(&review)
                .map(Some)
                .map_err(|e| e.to_string());
        }
        let peer_id = review.check.peer.as_ref().map(|peer| peer.peer_id.clone());
        let mut name = if let Some(reviewed) = &self.reviewed {
            let reviewed: Reviewed =
                serde_json::from_str(reviewed).map_err(|_| "Invalid review.")?;
            if reviewed.computer != review.check.computer || reviewed.peer_id != peer_id {
                return Err("The computer changed. Check it again.".into());
            }
            reviewed.network_name
        } else {
            None
        };
        if review.check.preparation == Preparation::Update {
            return Err(
                "That computer has an older OWC. Run `owc update` there, then add it again.".into(),
            );
        }
        let direction = match (review.direction, self.keep) {
            (Direction::Ask, Some(Keep::Mine)) => Direction::Here,
            (Direction::Ask, Some(Keep::Theirs)) => Direction::There,
            (Direction::Ask, None) => {
                return Err(
                    "Both computers share a network with others. Add --keep mine or --keep theirs."
                        .into(),
                );
            }
            (direction, _) => direction,
        };
        if can_name && direction == Direction::Here {
            if self.reviewed.is_none() {
                name = Some(super::setup::ask_network_name(mine.name.clone())?);
            }
            if mine.solo || name.is_some() {
                owc_control::check_network_name(name.as_deref().unwrap_or_default())?;
            }
        } else if name.is_some() {
            return Err("The network changed. Check the computer again.".into());
        }
        if self.reviewed.is_none() {
            self.confirm(&review, direction)?;
        }
        let added = timeout(LIMIT, async {
            match direction {
                Direction::Already => self.wake(review.check.peer.as_ref()).await,
                Direction::There => self.go_there(data, review.check.peer.as_ref()).await,
                _ => self.bring_here(data, name, mine, review.check).await,
            }
        })
        .await
        .map_err(|_| remote::LOST)??;
        let (saved, _) = Membership::load(&folder)?;
        if self.reviewed.is_some() {
            return Ok(Some(
                json!({ "peerId": added, "here": saved.peer.to_string() }).to_string(),
            ));
        }
        Ok(Some(format!(
            "{} {} is one of your computers now (peer {}).",
            Theme::for_stdout().ok("✓"),
            self.destination,
            short_id(&added)
        )))
    }

    fn confirm(&self, review: &Review, direction: Direction) -> Result<(), String> {
        let there = review.check.peer.as_ref();
        let question = match direction {
            Direction::Already => return Ok(()),
            Direction::There => format!(
                "Move this computer to {}, where {} is? The pages your computers fetched come along.",
                super::reads::network_label(there.and_then(|peer| peer.name.as_deref())),
                self.destination
            ),
            _ if there.is_some() => format!(
                "Move {} to your network? The pages your computers fetched come along.",
                self.destination
            ),
            _ if review.check.preparation == Preparation::Install => {
                format!("Install OWC on {} and add it?", self.destination)
            }
            _ => format!("Add {}?", self.destination),
        };
        if ask_confirm(&question, &Theme::for_stderr())? {
            Ok(())
        } else {
            Err("cancelled".into())
        }
    }

    async fn wake(&self, there: Option<&Peer>) -> Result<String, String> {
        let there = there.ok_or(remote::INVALID)?;
        if there.state != PeerState::Running {
            self.step("starting");
            let (_, notice) = owc_there(&self.destination, "peer start").await?;
            self.notice(notice);
        }
        Ok(there.peer_id.clone())
    }

    async fn go_there(&self, data: &Path, there: Option<&Peer>) -> Result<String, String> {
        let peer_id = self.wake(there).await?;
        self.step("joining");
        let (invitation, _) = owc_there(
            &self.destination,
            &format!("fleet invite --stdout --expected-peer {peer_id}"),
        )
        .await?;
        let invitation = std::str::from_utf8(&invitation).map_err(|_| remote::INVALID)?;
        Start::quiet(Limits::default(), self.discard)
            .join_with(data, None, invitation.trim(), None, replace::found(data)?)
            .await?;
        Ok(peer_id)
    }

    async fn bring_here(
        &self,
        data: &Path,
        name: Option<String>,
        mine: Peer,
        mut check: Check,
    ) -> Result<String, String> {
        let folder = peer_dir(data);
        let command = || remote::remote_command(&self.destination);
        let again = check
            .peer
            .as_ref()
            .is_some_and(|there| there.fleet_id == mine.fleet_id);
        let mut request = remote::Request {
            computer: check.computer,
            peer_id: check.peer.take().map(|peer| peer.peer_id),
            again,
            discard: self.discard,
        };
        if !request.computer.installed {
            self.step("installing");
            Remote::prepare(command()?, &request).await?;
            let next = remote::check_remote(self.destination.clone()).await?;
            request.computer.installed = true;
            if next.computer != request.computer {
                return Err("The computer changed. Check it again.".into());
            }
            request.peer_id = next.peer.map(|peer| peer.peer_id);
        }
        self.step("joining");
        let remote = Remote::prepare(command()?, &request)
            .await?
            .ok_or(remote::LOST)?;
        let (create, rename) = if mine.solo {
            (name, None)
        } else {
            (None, name)
        };
        if let Some(name) = create {
            Start::quiet(Limits::default(), false)
                .create(data, None, Some(name), false)
                .await?;
        }
        let ticket = Client::connect(&folder)
            .await
            .map_err(|e| e.to_string())?
            .invite(rename)
            .await
            .map_err(|e| e.to_string())?;
        let (saved, key) = Membership::load(&folder)?;
        let invitation = Zeroizing::new(Network::fleet_invitation(&folder, &saved, &key, &ticket)?);
        let (peer, notice) = remote.join(&invitation).await?;
        self.notice(notice);
        if peer.network_id != saved.network.id()
            || peer.fleet_id != Some(saved.fleet_id.to_string())
            || peer.state != PeerState::Running
        {
            return Err("OWC joined there, but its peer isn’t running. Add it again.".into());
        }
        Ok(peer.peer_id)
    }
}

#[derive(clap::Args)]
pub struct Remove {
    #[arg(help = "The computer’s peer ID, from `owc status`")]
    peer_id: String,
    #[arg(
        long,
        help = "Reach the computer over SSH, copy pages only it has, then reset it"
    )]
    over: Option<String>,
    #[arg(long, help = "Reset it even if pages would be lost")]
    discard: bool,
    #[arg(long, hide = true)]
    steps: bool,
    #[arg(skip)]
    moving: bool,
}

pub(super) struct HandedOver {
    connection: Client,
    discard: bool,
    warning: Option<String>,
}

pub(super) fn finish_handover(done: Option<HandedOver>, announced: bool, steps: bool) {
    let mut message = done.and_then(|done| done.warning).unwrap_or_default();
    if !announced {
        if !message.is_empty() {
            message.push(' ');
        }
        message.push_str("OWC could not confirm that another computer learnt of the deletion. Others may still show this peer as handing over pages until its report expires.");
    }
    if !message.is_empty() {
        if steps {
            write_stdout(&json!({ "step": "copied", "message": message }).to_string());
        } else {
            write_stderr(&message);
        }
    }
}

fn sites(count: u64, names: &[String]) -> String {
    let mut list = names.join(", ");
    if count > names.len() as u64 {
        list.push_str(&format!(" and {} more", count - names.len() as u64));
    }
    let noun = if count == 1 { "site" } else { "sites" };
    format!("{count} {noun} ({list})")
}

fn warning(progress: &Handover) -> Option<String> {
    (progress.one_copy > 0).then(|| {
        format!(
            "Only one copy of the pages from {} is confirmed elsewhere.",
            sites(progress.one_copy, &progress.one_copy_sites)
        )
    })
}

impl HandedOver {
    pub(super) async fn delete_now(&mut self) -> Result<bool, String> {
        let action = if self.discard {
            HandoverRequest::Discard
        } else {
            HandoverRequest::Delete
        };
        match self.connection.handover(action).await {
            Ok(Reply::Deleting(progress, announced)) => {
                if !self.discard {
                    self.warning = warning(&progress);
                }
                Ok(announced)
            }
            Ok(Reply::Unconfirmed(progress)) => Err(format!(
                "Pages from {} no longer have a confirmed copy elsewhere. Nothing was deleted. Try again when another computer can take the pages, or add --discard to delete them anyway.",
                sites(progress.without_copy, &progress.without_copy_sites)
            )),
            Ok(Reply::Failed(message)) => Err(message),
            _ => Err("The connection was lost. Check the peer before trying again.".into()),
        }
    }
}

impl Remove {
    pub(super) async fn local(
        folder: &Path,
        peer: &str,
        files: &Path,
        steps: bool,
        discard: bool,
        moving: bool,
    ) -> Result<HandedOver, String> {
        Self {
            peer_id: peer.into(),
            over: None,
            discard,
            steps,
            moving,
        }
        .hand_over(folder, &files.display().to_string())
        .await
    }

    pub async fn run(self, data: &Path) -> Result<Option<String>, String> {
        let folder = peer_dir(data);
        let (mine, _) = here(&folder).await?;
        if self.peer_id == mine.peer_id {
            return Err("That is this computer. Run this on another of your computers, or use `owc peer delete` here.".into());
        }
        if let Some(ssh) = &self.over
            && !self.steps
            && io::stderr().is_terminal()
            && !ask_confirm(
                &format!("Remove {ssh} and reset OWC there?"),
                &Theme::for_stderr(),
            )?
        {
            return Err("cancelled".into());
        }
        if let Some(ssh) = &self.over {
            let review = self.review(ssh).await?;
            if review["olderFolder"].is_string() || review["moving"] == true {
                return Err("OWC cannot hand over older data or pages still moving between networks. Nothing was deleted. Check the files on that computer.".into());
            }
            let files = review["archiveFolder"]
                .as_str()
                .or_else(|| review["peerFolder"].as_str())
                .ok_or(OLDER)?;
            let (status, _) = owc_there(ssh, "status --json").await?;
            let status: Value = serde_json::from_slice(&status).map_err(|_| remote::INVALID)?;
            if status["peer"]["state"] == "stopped"
                && let Err(e) = owc_there(ssh, "peer start").await
            {
                if !self.discard {
                    return Err(format!(
                        "OWC could not start the peer on {ssh}. {e} The files are in {files}. Nothing was deleted. Add --discard only if you want to delete them anyway."
                    ));
                }
                self.step(json!({ "step": "resetting" }));
                owc_there(
                    ssh,
                    &format!("peer delete --finish {} --discard", self.peer_id),
                )
                .await?;
                finish_handover(None, false, self.steps);
            } else {
                let mut handover = self.hand_over(&folder, files).await?;
                if self.review(ssh).await?["fingerprint"] != review["fingerprint"] {
                    return Err("That computer’s peer changed. Nothing was deleted.".into());
                }
                self.step(json!({ "step": "resetting" }));
                let announced = handover.delete_now().await?;
                owc_there(ssh, &format!("peer delete --finish {}", self.peer_id)).await?;
                finish_handover(Some(handover), announced, self.steps);
            }
        } else {
            Client::connect(&folder)
                .await
                .map_err(|e| e.to_string())?
                .remove(self.peer_id.clone())
                .await
                .map_err(|e| e.to_string())?;
        }
        Ok(Some(if self.steps {
            json!({ "removed": self.peer_id }).to_string()
        } else {
            format!("{} Removed.", Theme::for_stdout().ok("✓"))
        }))
    }

    fn step(&self, step: Value) {
        if self.steps {
            write_stdout(&step.to_string());
        } else if let Some(sites) = step["sites"].as_u64()
            && io::stderr().is_terminal()
        {
            write_stderr(&format!("Sites left to copy: {sites}"));
        }
    }

    async fn review(&self, ssh: &str) -> Result<Value, String> {
        let (review, _) = owc_there(ssh, "peer delete --review").await?;
        let review: Value = serde_json::from_slice(&review).map_err(|_| remote::INVALID)?;
        if let Some(message) = review["interrupted"].as_str() {
            return Err(format!("On {ssh}: {message}"));
        }
        if review["kind"] == "unreadable" {
            return Err(replace::UNREADABLE.into());
        }
        if review["peerId"].as_str() != Some(&self.peer_id) {
            return Err("That computer has a different peer. Check it again.".into());
        }
        if !review["fingerprint"]
            .as_str()
            .is_some_and(|id| id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err(remote::INVALID.into());
        }
        Ok(review)
    }

    async fn hand_over(&self, folder: &Path, files: &str) -> Result<HandedOver, String> {
        let stalled = if cfg!(debug_assertions) && std::env::var_os("OWC_TEST_STALLED").is_some() {
            Duration::from_secs(2)
        } else {
            STALLED
        };
        let (mut least, mut moved) = (u64::MAX, Instant::now());
        let mut connection = None;
        loop {
            if connection.is_none() {
                let mut next = Client::connect(folder).await.map_err(|e| e.to_string())?;
                next.leave(self.peer_id.clone())
                    .await
                    .map_err(|e| e.to_string())?;
                connection = Some(next);
            }
            let stream = connection.as_mut().unwrap();
            let progress = match stream
                .handover(if self.moving {
                    HandoverRequest::Move
                } else {
                    HandoverRequest::Progress
                })
                .await
                .map_err(|e| e.to_string())?
            {
                Reply::Details(details) if details.peer_id == self.peer_id => {
                    details.handover.ok_or(OLDER)?
                }
                Reply::Unreachable if least == u64::MAX && moved.elapsed() < stalled => {
                    connection = None;
                    sleep(Duration::from_secs(1)).await;
                    continue;
                }
                Reply::Unreachable => {
                    return Err("The computer didn’t answer, so nothing was removed.".into());
                }
                Reply::Failed(message) => return Err(message),
                _ => return Err("That computer isn’t one of yours.".into()),
            };
            let held = progress.without_copy;
            if held == 0 || self.discard {
                return Ok(HandedOver {
                    connection: connection.unwrap(),
                    discard: self.discard,
                    warning: warning(&progress),
                });
            }
            let first = least == u64::MAX;
            if held < least {
                (least, moved) = (held, Instant::now());
                self.step(json!({ "step": "copying", "sites": held }));
            }
            if !(progress.alone && first) && moved.elapsed() < stalled {
                sleep(Duration::from_secs(1)).await;
                continue;
            }
            let names = sites(held, &progress.without_copy_sites);
            let mut message = if progress.alone {
                format!(
                    "There is no other computer in this network. The only copies of pages from {names} are in {files}."
                )
            } else {
                format!(
                    "Pages from {names} have no confirmed copy elsewhere. The files are in {files}."
                )
            };
            if progress.unreachable && !progress.alone {
                message =
                    format!("OWC could not reach another computer in this network. {message}");
            }
            if let Some(warning) = warning(&progress) {
                message.push_str(&format!(" {warning}"));
            }
            if !self.steps && io::stdin().is_terminal() && io::stderr().is_terminal() {
                write_stderr(&message);
                match super::setup::ask_select(
                    "What would you like to do?",
                    vec!["Cancel", "Wait", "Delete anyway"],
                    &Theme::for_stderr(),
                )? {
                    1 => {
                        moved = Instant::now();
                        continue;
                    }
                    2 => {
                        return Ok(HandedOver {
                            connection: connection.unwrap(),
                            discard: true,
                            warning: warning(&progress),
                        });
                    }
                    _ => return Err("Nothing was deleted.".into()),
                }
            }
            return Err(format!(
                "{message} Nothing was deleted. Try again when another computer can take the pages, or add --discard to delete them anyway."
            ));
        }
    }
}

#[test]
fn a_short_list_of_sites_still_gives_the_full_count() {
    assert_eq!(
        sites(54, &["one.test".into(), "two.test".into()]),
        "54 sites (one.test, two.test and 52 more)"
    );
}
