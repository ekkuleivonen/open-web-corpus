use std::io::{self, IsTerminal};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use owc::Limits;
use owc::display::{Theme, short_id, write_stderr, write_stdout};
use owc::network::{Membership, Network};
use owc_control::fleet::{Limit, Operation, Reply};
use owc_control::remote::{self, Check, Computer, Direction, Peer, PeerState, Preparation, Remote};
use owc_control::{Client, peer_dir};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::time::{Instant, sleep, timeout};
use zeroize::Zeroizing;

use super::{replace, setup::Start, setup::ask_confirm};

const LIMIT: Duration = Duration::from_secs(600);
const STALLED: Duration = Duration::from_secs(60);
const TELL: Duration = Duration::from_secs(2);
const OLDER: &str = "That computer has an older OWC. Update it, then remove it.";
const OWN_NETWORK: &str = "My network";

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
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Reviewed {
    computer: Computer,
    peer_id: Option<String>,
}

async fn here(folder: &Path) -> Result<(Membership, Peer), String> {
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
    Ok((saved, peer))
}

async fn owc_there(ssh: &str, args: &str) -> Result<Zeroizing<Vec<u8>>, String> {
    let output = remote::remote_command(ssh)?
        .arg(format!(
            r#"exec "$HOME/.local/bin/owc" --data "$HOME/.local/share/owc" {args}"#
        ))
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|e| e.to_string())?;
    let stdout = Zeroizing::new(output.stdout);
    if output.status.success() {
        return Ok(stdout);
    }
    let message = String::from_utf8_lossy(&output.stderr);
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

    async fn look(&self, here: &Peer) -> Result<Review, String> {
        let check = remote::check_remote(self.destination.clone()).await?;
        let direction = match &check.peer {
            Some(there) if here.removed.contains(&there.peer_id) => Direction::Here,
            there => remote::direction(here, there.as_ref())?,
        };
        Ok(Review { check, direction })
    }

    pub async fn run(self, data: &Path) -> Result<Option<String>, String> {
        if !self.review && self.reviewed.is_none() && !io::stderr().is_terminal() {
            return Err("Use a terminal to review the computer before adding it.".into());
        }
        let folder = peer_dir(data);
        let (saved, mine) = here(&folder).await?;
        let review = self.look(&mine).await?;
        if self.review {
            return serde_json::to_string(&review)
                .map(Some)
                .map_err(|e| e.to_string());
        }
        let peer_id = review.check.peer.as_ref().map(|peer| peer.peer_id.clone());
        if let Some(reviewed) = &self.reviewed {
            let reviewed: Reviewed =
                serde_json::from_str(reviewed).map_err(|_| "Invalid review.")?;
            if reviewed.computer != review.check.computer || reviewed.peer_id != peer_id {
                return Err("The computer changed. Check it again.".into());
            }
        }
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
        if self.reviewed.is_none() {
            self.confirm(&review, direction)?;
        }
        let added = timeout(LIMIT, async {
            match direction {
                Direction::Already => self.wake(review.check.peer.as_ref()).await,
                Direction::There => self.go_there(data, review.check.peer.as_ref()).await,
                _ => self.bring_here(data, saved, mine, review.check).await,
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
            owc_there(&self.destination, "peer start").await?;
        }
        Ok(there.peer_id.clone())
    }

    async fn go_there(&self, data: &Path, there: Option<&Peer>) -> Result<String, String> {
        let peer_id = self.wake(there).await?;
        self.step("joining");
        let invitation = owc_there(
            &self.destination,
            &format!("fleet invite --stdout --expected-peer {peer_id}"),
        )
        .await?;
        let invitation = std::str::from_utf8(&invitation).map_err(|_| remote::INVALID)?;
        Start::quiet(Limits::default())
            .join_with(data, None, invitation.trim(), None, replace::found(data)?)
            .await?;
        Ok(peer_id)
    }

    async fn bring_here(
        &self,
        data: &Path,
        saved: Membership,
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
        if saved.solo {
            Start::quiet(Limits::default())
                .create(
                    data,
                    None,
                    Some(OWN_NETWORK.into()),
                    saved.network.protection,
                    false,
                )
                .await?;
        }
        let (saved, key) = Membership::load(&folder)?;
        let ticket = Client::connect(&folder)
            .await
            .map_err(|e| e.to_string())?
            .invite()
            .await
            .map_err(|e| e.to_string())?;
        let invitation = Zeroizing::new(Network::fleet_invitation(&folder, &saved, &key, &ticket)?);
        let peer = remote.join(&invitation).await?;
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
}

impl Remove {
    pub async fn run(self, data: &Path) -> Result<Option<String>, String> {
        let folder = peer_dir(data);
        let (_, mine) = here(&folder).await?;
        let own = self.peer_id == mine.peer_id;
        if own && !self.steps {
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
        let client = async || Client::connect(&folder).await.map_err(|e| e.to_string());
        if let Some(ssh) = &self.over {
            self.reset_key(ssh).await?;
            if !self.discard {
                self.hand_over(&client).await?;
            }
        }
        if own && !self.discard {
            self.hand_over(&client).await?;
        }
        client()
            .await?
            .remove(self.peer_id.clone())
            .await
            .map_err(|e| e.to_string())?;
        if own {
            self.step(json!({ "step": "resetting" }));
            sleep(TELL).await;
            let found = replace::found(data)?.ok_or(remote::INVALID)?;
            replace::install(data, Some(&found), None, false).await?;
        }
        if let Some(ssh) = &self.over {
            self.step(json!({ "step": "resetting" }));
            let fingerprint = self.reset_key(ssh).await?;
            owc_there(ssh, &format!("peer delete --reviewed {fingerprint}")).await?;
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
        } else if let Some(sites) = step["sites"].as_u64() {
            write_stderr(&format!("Sites left to copy: {sites}"));
        }
    }

    async fn reset_key(&self, ssh: &str) -> Result<String, String> {
        let review = owc_there(ssh, "peer delete --review").await?;
        let review: Value = serde_json::from_slice(&review).map_err(|_| remote::INVALID)?;
        if review["peerId"].as_str() != Some(&self.peer_id) {
            return Err("That computer has a different peer. Check it again.".into());
        }
        Ok(review["fingerprint"]
            .as_str()
            .ok_or(remote::INVALID)?
            .to_owned())
    }

    async fn hand_over(
        &self,
        client: &impl AsyncFn() -> Result<Client, String>,
    ) -> Result<(), String> {
        let ask = async |operation| {
            client()
                .await?
                .fleet(self.peer_id.clone(), operation)
                .await
                .map_err(|e| e.to_string())
        };
        let mut leaving = false;
        let result = self.empty(&ask, &mut leaving).await;
        if leaving && result.is_err() {
            let stay = Operation::Edit {
                cpu_millicores: Limit::Keep,
                memory_bytes: Limit::Keep,
                disk_bytes: Limit::Recommended,
            };
            let _ = ask(stay).await;
        }
        result
    }

    async fn empty(
        &self,
        ask: &impl AsyncFn(Operation) -> Result<Reply, String>,
        leaving: &mut bool,
    ) -> Result<(), String> {
        let (mut least, mut moved) = (u64::MAX, Instant::now());
        loop {
            let operation = if *leaving {
                Operation::Inspect
            } else {
                Operation::Leave
            };
            match ask(operation).await? {
                Reply::Details(details) => {
                    let held = details.sites_held.ok_or(OLDER);
                    if *leaving && held == Ok(0) {
                        return Ok(());
                    }
                    *leaving = true;
                    let held = held?;
                    if held < least {
                        (least, moved) = (held, Instant::now());
                        self.step(json!({ "step": "copying", "sites": held }));
                    }
                }
                Reply::Unreachable => (),
                Reply::Failed(message) => return Err(message),
                _ => return Err("That computer isn’t one of yours.".into()),
            }
            if moved.elapsed() > STALLED {
                if !*leaving {
                    return Err("The computer didn’t answer, so nothing was removed.".into());
                }
                self.step(json!({ "step": "stalled", "sites": least }));
                return Err(format!(
                    "Pages from {least} sites on that computer have no other copy yet, so nothing was removed. Free some space on your other computers, or add --discard to delete them."
                ));
            }
            sleep(Duration::from_secs(1)).await;
        }
    }
}
