use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, IsTerminal, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use owc::Limits;
use owc::network::{Joined, Membership, Network, Protection};
use owc_control::remote::{self, Computer, PeerState, Remote};
use owc_control::{Contribution, MAX_INVITATION, peer_dir};
use owc_keys::FleetSecret;

use super::replace::{self, Found};
use rustix::fs::{CWD, RenameFlags, renameat_with};
use serde_json::json;
use tokio::time::{Duration, timeout};

const DUPLICATE: &str = "another peer appeared in this folder during setup; check `owc status`";
const TERMINAL: &str = "review requires a terminal; for unattended setup use --yes and supply invitations with --stdin";

#[derive(clap::Args)]
pub struct Start {
    #[arg(long, help = "Confirm without interactive review")]
    yes: bool,
    #[arg(long, help = "Leave the peer stopped until peer start or peer run")]
    no_start: bool,
    #[arg(
        long,
        help = "With --yes, delete a peer or older data already in the data folder"
    )]
    replace: bool,
    #[command(flatten)]
    limits: Limits,
    #[arg(long, hide = true, conflicts_with = "yes")]
    review: bool,
    #[arg(long, hide = true, requires = "yes")]
    reviewed: Option<String>,
}

#[derive(clap::Args)]
pub struct Add {
    destination: String,
    #[arg(long, hide = true, requires = "expected_peer")]
    reviewed: Option<String>,
    #[arg(long, hide = true, requires = "reviewed")]
    expected_peer: Option<String>,
    #[command(flatten)]
    limits: Limits,
}

impl Add {
    pub async fn run(mut self, folder: &Path) -> Result<Option<String>, String> {
        let (saved, key) = Membership::load(folder)?;
        let name = super::reads::network_label(saved.network.name.as_deref());
        let native = self.reviewed.is_some();
        let computer: Computer = if let Some(json) = self.reviewed {
            serde_json::from_str(&json).map_err(|_| "Invalid destination.")?
        } else {
            if !io::stderr().is_terminal() {
                return Err(
                    "Use a terminal to review the destination, or transfer a private invitation."
                        .into(),
                );
            }
            let mut check = remote::check_remote(self.destination.clone()).await?;
            if !check.computer.installed {
                let question = format!(
                    "Install owc {} in {}:.local/bin for {}? [y/N]",
                    check.version, self.destination, check.computer.user
                );
                if !matches!(prompt(&question)?.to_lowercase().as_str(), "y" | "yes") {
                    return Err("setup cancelled".into());
                }
                let mut expected = check.computer;
                let request = remote::Request {
                    computer: expected,
                    name: String::new(),
                    limits: Default::default(),
                };
                timeout(
                    Duration::from_secs(300),
                    Remote::prepare(remote::remote_command(&self.destination)?, &request, true),
                )
                .await
                .map_err(|_| remote::LOST)??;
                expected = request.computer;
                expected.installed = true;
                check = remote::check_remote(self.destination.clone()).await?;
                if check.computer != expected {
                    return Err("The destination changed. Check it again.".into());
                }
            }
            eprintln!(
                "Add {} as {} in {}/.local/share/owc. This sends your fleet secret over SSH and starts a new peer there.",
                self.destination, check.computer.user, check.computer.home
            );
            confirm(
                name,
                &check.recommended.ok_or(remote::INVALID)?,
                &mut self.limits,
            )?;
            check.computer
        };
        if computer.ssh != self.destination
            || self
                .expected_peer
                .is_some_and(|id| id != saved.peer.to_string())
        {
            return Err("The connection changed.".into());
        }
        let request = remote::Request {
            computer,
            name: String::new(),
            limits: self.limits.amounts(),
        };
        timeout(Duration::from_secs(300), async {
            let command = remote::remote_command(&self.destination)?;
            let Some(remote) = Remote::prepare(command, &request, true).await? else {
                return Ok(None);
            };
            let mut client = owc_control::Client::connect(folder).await.map_err(|e| e.to_string())?;
            let current = client.check_target().await.map_err(|e| e.to_string())?;
            if current.peer_id != saved.peer.to_string()
                || current.fleet_id != saved.fleet_id.to_string()
                || current.network_id != saved.network.id()
                || current.removed.contains(&current.peer_id)
            {
                return Err("Not a current member of this fleet.".into());
            }
            let ticket = client.invite().await.map_err(|e| e.to_string())?;
            let invitation = Network::fleet_invitation(folder, &saved, &key, &ticket)?;
            let peer = remote.join(&invitation).await?;
            if peer.network_id != current.network_id
                || peer.fleet_id.as_ref() != Some(&current.fleet_id)
                || current.fleet_ids.contains_key(&peer.peer_id)
                || peer.state != PeerState::Running
            {
                return Err("Could not confirm the new peer. Check its identity and state before continuing.".into());
            }
            Ok(Some(if native {
                peer.peer_id
            } else {
                format!("Added peer {} to {name}. Looking for other peers.", peer.peer_id)
            }))
        }).await.map_err(|_| remote::LOST)?
    }
}

fn prompt(message: &str) -> Result<String, String> {
    if !io::stderr().is_terminal() {
        return Err(TERMINAL.into());
    }
    let tty = File::open("/dev/tty").map_err(|_| TERMINAL)?;
    eprint!("{message} ");
    let mut line = String::new();
    if BufReader::new(tty).read_line(&mut line).unwrap_or(0) == 0 {
        return Err("setup cancelled".into());
    }
    Ok(line.trim().to_owned())
}

fn amount(recommended: Option<u64>, limit: Option<u64>, unit: &str) -> String {
    let value = recommended.map(|n| n.min(limit.unwrap_or(u64::MAX)));
    value.map_or_else(
        || "unknown".into(),
        |n| {
            let n = match unit {
                "MiB" => n >> 20,
                "GiB" => n >> 30,
                _ => n,
            };
            format!("{n} {unit}")
        },
    )
}

fn edit(
    recommended: &Contribution,
    limits: &mut Limits,
    mut ask: impl FnMut(&str) -> Result<String, String>,
) -> Result<(), String> {
    eprintln!(
        "Limits can only reduce the recommendations. Enter keeps a value; c cancels this edit."
    );
    let mut draft = limits.clone();
    let mib = 1 << 20;
    let gib = 1 << 30;
    for (label, field, recommendation, unit, persist) in [
        (
            "CPU (millicores)",
            &mut draft.cpu_millicores,
            recommended.cpu_millicores,
            1,
            false,
        ),
        (
            "Memory (MiB)",
            &mut draft.memory_bytes,
            recommended.memory_bytes,
            mib,
            false,
        ),
        (
            "Storage (GiB)",
            &mut draft.disk_bytes,
            recommended.disk_bytes,
            gib,
            true,
        ),
    ] {
        let max = recommendation.map(|n| n / unit);
        loop {
            let answer = ask(label)?;
            if answer.is_empty() {
                break;
            }
            if answer.eq_ignore_ascii_case("c") {
                return Ok(());
            }
            let Some(n) = answer
                .parse::<u64>()
                .ok()
                .filter(|n| *n > 0)
                .and_then(|n| n.checked_mul(unit))
            else {
                eprintln!("Use a whole amount greater than zero.");
                continue;
            };
            *field = match max {
                Some(max) if n / unit > max => {
                    eprintln!("Enter at most {max} for {label}.");
                    continue;
                }
                Some(max) if !persist && n / unit == max => None,
                _ => Some(n),
            };
            break;
        }
    }
    if matches!(
        ask("Save changes? [y/N]")?.to_ascii_lowercase().as_str(),
        "y" | "yes"
    ) {
        *limits = draft;
    }
    Ok(())
}

fn confirm(name: &str, recommended: &Contribution, limits: &mut Limits) -> Result<(), String> {
    eprintln!(
        "The peer can fetch and index public pages, help answer queries, and store and share pages.\nPeers can pass on signed reports of your peer and fleet IDs, contribution, IP country when known and OWC CPU, memory and storage usage while the report stays on the board. IP Geolocation by DB-IP (https://db-ip.com/)."
    );
    let default_storage = recommended.disk_bytes.filter(|n| *n > 0);
    loop {
        let custom = limits.cpu_millicores.is_some()
            || limits.memory_bytes.is_some()
            || limits
                .disk_bytes
                .is_some_and(|n| Some(n) != default_storage);
        let label = if custom {
            "contribution"
        } else {
            "recommended contribution"
        };
        eprintln!(
            "Your {label} to {name} (based on the peer’s computer):\nCPU {} · Memory {} · Storage {}",
            amount(
                recommended.cpu_millicores,
                limits.cpu_millicores,
                "millicores"
            ),
            amount(recommended.memory_bytes, limits.memory_bytes, "MiB"),
            amount(recommended.disk_bytes, limits.disk_bytes, "GiB")
        );
        match prompt("Continue? [y]es / [e]dit contribution / [r]estore recommendations / [N]o:")?
            .to_lowercase()
            .as_str()
        {
            "y" | "yes" => {
                if let Some(rec) = default_storage {
                    limits.disk_bytes = Some(limits.disk_bytes.map_or(rec, |cap| cap.min(rec)));
                }
                return Ok(());
            }
            "r" => {
                *limits = Limits {
                    disk_bytes: default_storage,
                    ..Limits::default()
                };
            }
            "e" => edit(recommended, limits, prompt)?,
            _ => return Err("setup cancelled".into()),
        }
    }
}

impl Start {
    pub async fn create(
        self,
        data: &Path,
        name: Option<String>,
        protection: Protection,
    ) -> Result<Option<String>, String> {
        let existing = replace::found(data)?;
        let name = match name {
            None if !self.yes && !self.review => Some(prompt("Network name:")?),
            other => other,
        };
        let fingerprint = blake3::hash(&serde_json::to_vec(&(&name, protection)).unwrap());
        let network = Network::create(name, protection)?;
        self.finish(
            data,
            Joined {
                network,
                fleet: None,
            },
            "create",
            fingerprint,
            existing,
        )
        .await
    }

    pub async fn join(
        self,
        data: &Path,
        stdin: bool,
        backup: Option<PathBuf>,
    ) -> Result<Option<String>, String> {
        let existing = replace::found(data)?;
        let ticket = if stdin {
            if io::stdin().is_terminal() {
                return Err(
                    "redirect the invitation into --stdin, or use `owc join` for hidden input"
                        .into(),
                );
            }
            let mut text = String::new();
            io::stdin()
                .take(MAX_INVITATION as u64 + 3)
                .read_to_string(&mut text)
                .map_err(|_| "invalid invitation")?;
            if text.len() > MAX_INVITATION + 2 {
                return Err("invitation too long".into());
            }
            text
        } else {
            if !io::stdin().is_terminal() {
                return Err(TERMINAL.into());
            }
            rpassword::prompt_password("Paste invitation (hidden): ")
                .map_err(|_| "could not read the invitation")?
        };
        let ticket = ticket.trim();
        let mut joined = Network::join(ticket)?;
        let mut fingerprint = blake3::Hasher::new();
        fingerprint.update(ticket.as_bytes());
        let action = match (joined.fleet.is_some(), backup) {
            (true, Some(_)) => {
                return Err("recovery needs a network invitation, not a fleet invitation".into());
            }
            (true, None) => "fleet",
            (false, None) => "network",
            (false, Some(file)) => {
                let mut bytes = Vec::new();
                File::open(file)
                    .and_then(|f| f.take(129).read_to_end(&mut bytes))
                    .map_err(|_| "cannot read fleet secret")?;
                let fleet = FleetSecret::decode(&bytes).map_err(|_| "invalid fleet secret")?;
                if blake3::Hash::from(fleet.network_id).to_string() != joined.network.id() {
                    return Err("fleet secret belongs to a different network".into());
                }
                fingerprint.update(fleet.key.public().as_bytes());
                joined.fleet = Some(fleet);
                "recover"
            }
        };
        self.finish(data, joined, action, fingerprint.finalize(), existing)
            .await
    }

    async fn finish(
        mut self,
        data: &Path,
        joined: Joined,
        action: &str,
        fingerprint: blake3::Hash,
        existing: Option<Found>,
    ) -> Result<Option<String>, String> {
        let folder = peer_dir(data);
        let Joined { network, fleet } = joined;
        let name = super::reads::network_label(network.name.as_deref());
        if let Some(current) = existing
            .as_ref()
            .and_then(|found| found.same_network(&network.id()))
        {
            return Err(format!(
                "this computer’s peer is already in {current}; start it with `owc peer start`"
            ));
        }
        if let Some(found) = &existing
            && self.yes
            && !self.replace
        {
            return Err(format!(
                "{}\nAdd --replace to delete it and continue.",
                found.describe()
            ));
        }
        let fingerprint = match &existing {
            Some(found) => blake3::hash(&[fingerprint.as_bytes(), found.key().as_bytes()].concat()),
            None => fingerprint,
        };
        let recommended = Limits::recommended(data);
        if self.review {
            return Ok(Some(json!({"name":name, "action":action, "recommended":recommended, "fingerprint":fingerprint.to_string(), "replaces": existing.as_ref().map(Found::json)}).to_string()));
        }
        if self
            .reviewed
            .as_ref()
            .is_some_and(|id| *id != fingerprint.to_string())
        {
            return Err("the setup details changed; review again".into());
        }
        if self.reviewed.is_some() {
            if self.limits.disk_bytes.is_none() && recommended.disk_bytes.is_some() {
                return Err("the setup details changed; review again".into());
            }
            for (limit, max) in [
                (self.limits.cpu_millicores, recommended.cpu_millicores),
                (self.limits.memory_bytes, recommended.memory_bytes),
                (self.limits.disk_bytes, recommended.disk_bytes),
            ] {
                if limit.is_some_and(|n| max.is_none_or(|r| n > r)) {
                    return Err(
                        "the computer’s resources changed; review the contribution again".into(),
                    );
                }
            }
        }
        if !self.yes {
            eprintln!(
                "{name}: {}",
                match action {
                    "create" => "Start a new network and fleet.",
                    "network" => "Join with your own new fleet.",
                    "recover" =>
                        "Recover your fleet with a new peer ID. This does not restore lost files.",
                    _ => "Join the sender’s fleet. Only use this on your own computers.",
                }
            );
            if let Some(found) = &existing {
                eprintln!("{}", found.describe());
                if !matches!(
                    prompt("Delete it and continue? [y/N]")?
                        .to_lowercase()
                        .as_str(),
                    "y" | "yes"
                ) {
                    return Err("setup cancelled; nothing was deleted".into());
                }
            }
            confirm(name, &recommended, &mut self.limits)?;
        }
        if let Some(cap) = self.limits.disk_bytes {
            if recommended.disk_bytes.is_none_or(|rec| cap > rec) {
                return Err("storage limit exceeds the recommended contribution".into());
            }
        } else if let Some(rec) = recommended.disk_bytes.filter(|n| *n > 0) {
            self.limits.disk_bytes = Some(rec);
        }
        if let Some(found) = &existing {
            replace::delete(data, found).await?;
        }
        fs::create_dir_all(data).map_err(|e| e.to_string())?;
        let stage = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(data)
            .map_err(|e| e.to_string())?;
        self.limits.save(stage.path()).map_err(|e| e.to_string())?;
        let saved = match fleet {
            Some(fleet) => network.initialise_fleet(stage.path(), fleet),
            None => network.initialise(stage.path()),
        }
        .map_err(|e| e.to_string())?;
        renameat_with(CWD, stage.path(), CWD, &folder, RenameFlags::NOREPLACE).map_err(|e| {
            if folder.exists() {
                DUPLICATE.to_owned()
            } else {
                e.to_string()
            }
        })?;
        File::open(data)
            .and_then(|dir| dir.sync_all())
            .map_err(|e| format!("peer created; check `owc status` before continuing: {e}"))?;
        if matches!(action, "create" | "network") {
            eprintln!(
                "Save your fleet secret somewhere safe away from this computer with `owc fleet backup <file>`. Anyone with it can act as your fleet. OWC cannot recover it for you."
            );
        } else if action == "fleet" {
            eprintln!("Keep the fleet secret private. Delete both copies of the fleet invitation.");
        }
        let result = if self.no_start {
            Some(format!(
                "network {}\nfleet {}\npeer {}\nstatus stopped",
                saved.network.id(),
                saved.fleet_id,
                saved.peer
            ))
        } else {
            let peers = if self.reviewed.is_some() {
                super::Peers::Unwatched
            } else if action == "create" {
                super::Peers::Known
            } else {
                super::Peers::Expected
            };
            super::run_peer_start(data, peers).await.map_err(|e| format!("peer created; check `owc status` and use `owc peer start` if stopped, not setup: {e}"))?
        };
        if self.reviewed.is_some() {
            return Ok(Some(saved.peer.to_string()));
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contribution_edits_retry_above_the_recommendation_and_save_with_uppercase_yes() {
        let recommended = Contribution {
            cpu_millicores: Some(500),
            memory_bytes: Some((256 << 20) + 1),
            disk_bytes: Some(100 << 30),
            ..Contribution::default()
        };
        let mut limits = Limits::default();
        let mut answers = ["501", "0", "25", "0", "256", "0", "40", "Y"].into_iter();
        edit(&recommended, &mut limits, |_| {
            Ok(answers.next().unwrap().to_owned())
        })
        .unwrap();
        assert_eq!(limits.cpu_millicores, Some(25));
        assert_eq!(limits.memory_bytes, None);
        assert_eq!(limits.disk_bytes, Some(40 << 30));

        let mut answers = ["500", "", "100", "yes"].into_iter();
        edit(&recommended, &mut limits, |_| {
            Ok(answers.next().unwrap().to_owned())
        })
        .unwrap();
        assert_eq!(limits.cpu_millicores, None);
        assert_eq!(limits.memory_bytes, None);
        assert_eq!(limits.disk_bytes, Some(100 << 30));
    }
}
