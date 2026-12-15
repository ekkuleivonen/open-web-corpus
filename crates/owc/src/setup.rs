use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, IsTerminal, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use owc::Limits;
use owc::network::{Joined, Network, Protection};
use owc_control::{Contribution, MAX_INVITATION, peer_dir};
use owc_keys::FleetSecret;
use rustix::fs::{CWD, RenameFlags, renameat_with};
use serde_json::json;

const DUPLICATE: &str =
    "a peer already exists; connect to it, use `owc peer start` or choose a fresh --data folder";
const TERMINAL: &str = "review requires a terminal; for unattended setup use --yes and supply invitations with --stdin";

#[derive(clap::Args)]
pub struct Start {
    #[arg(long, help = "Confirm without interactive review")]
    yes: bool,
    #[arg(long, help = "Leave the peer stopped until peer start or peer run")]
    no_start: bool,
    #[command(flatten)]
    limits: Limits,
    #[arg(long, hide = true, conflicts_with = "yes")]
    review: bool,
    #[arg(long, hide = true, requires = "yes")]
    reviewed: Option<String>,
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
        |n| format!("{} {unit}", if unit == "MiB" { n >> 20 } else { n }),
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
    for (label, field, recommendation, unit) in [
        (
            "CPU (millicores)",
            &mut draft.cpu_millicores,
            recommended.cpu_millicores,
            1,
        ),
        (
            "Memory (MiB)",
            &mut draft.memory_bytes,
            recommended.memory_bytes,
            mib,
        ),
        (
            "Storage (MiB)",
            &mut draft.disk_bytes,
            recommended.disk_bytes,
            mib,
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
            let Some(n) = answer.parse::<u64>().ok().and_then(|n| n.checked_mul(unit)) else {
                eprintln!("Use a whole, non-negative amount.");
                continue;
            };
            *field = match max {
                Some(max) if n / unit > max => {
                    eprintln!("Enter at most {max} for {label}.");
                    continue;
                }
                Some(max) if n / unit == max => None,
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
        "This computer can fetch and index public pages, help answer queries, and store and share pages and indexes."
    );
    loop {
        let label = if *limits == Limits::default() {
            "recommended contribution"
        } else {
            "contribution"
        };
        eprintln!(
            "Your {label} to {name} (based on this computer’s hardware):\nCPU {} · Memory {} · Storage {}",
            amount(
                recommended.cpu_millicores,
                limits.cpu_millicores,
                "millicores"
            ),
            amount(recommended.memory_bytes, limits.memory_bytes, "MiB"),
            amount(recommended.disk_bytes, limits.disk_bytes, "MiB")
        );
        match prompt("Continue? [y]es / [e]dit contribution / [r]estore recommendations / [N]o:")?
            .to_lowercase()
            .as_str()
        {
            "y" | "yes" => return Ok(()),
            "r" => *limits = Limits::default(),
            "e" => edit(recommended, limits, prompt)?,
            _ => return Err("setup cancelled".into()),
        }
    }
}

fn check_destination(data: &Path) -> Result<(), String> {
    let folder = peer_dir(data);
    if folder.try_exists().map_err(|e| e.to_string())? || folder.is_symlink() {
        return Err(DUPLICATE.into());
    }
    Ok(())
}

impl Start {
    pub async fn create(
        self,
        data: &Path,
        name: Option<String>,
        protection: Protection,
    ) -> Result<Option<String>, String> {
        check_destination(data)?;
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
        )
        .await
    }

    pub async fn join(
        self,
        data: &Path,
        stdin: bool,
        backup: Option<PathBuf>,
    ) -> Result<Option<String>, String> {
        check_destination(data)?;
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
        self.finish(data, joined, action, fingerprint.finalize())
            .await
    }

    async fn finish(
        mut self,
        data: &Path,
        joined: Joined,
        action: &str,
        fingerprint: blake3::Hash,
    ) -> Result<Option<String>, String> {
        let folder = peer_dir(data);
        let Joined { network, fleet } = joined;
        let name = network.name.as_deref().unwrap_or("Unnamed network");
        let recommended = Limits::recommended(data);
        if self.review {
            return Ok(Some(json!({"name":name, "action":action, "recommended":recommended, "fingerprint":fingerprint.to_string()}).to_string()));
        }
        if self
            .reviewed
            .as_ref()
            .is_some_and(|id| *id != fingerprint.to_string())
        {
            return Err("the setup details changed; review again".into());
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
            confirm(name, &recommended, &mut self.limits)?;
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
            super::run_peer_start(data).await.map_err(|e| format!("peer created; check `owc status` and use `owc peer start` if stopped, not setup: {e}"))?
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
            disk_bytes: Some(1024 << 20),
            ..Contribution::default()
        };
        let mut limits = Limits::default();
        let mut answers = ["501", "25", "256", "100", "Y"].into_iter();
        edit(&recommended, &mut limits, |_| {
            Ok(answers.next().unwrap().to_owned())
        })
        .unwrap();
        assert_eq!(limits.cpu_millicores, Some(25));
        assert_eq!(limits.memory_bytes, None);
        assert_eq!(limits.disk_bytes, Some(100 << 20));

        let mut answers = ["500", "", "1024", "yes"].into_iter();
        edit(&recommended, &mut limits, |_| {
            Ok(answers.next().unwrap().to_owned())
        })
        .unwrap();
        assert!(limits == Limits::default());
    }
}
