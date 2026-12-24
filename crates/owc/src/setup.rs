use std::fs::{self, File};
use std::io::{self, IsTerminal, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use inquire::ui::{RenderConfig, Styled};
use inquire::{Confirm, InquireError, Select, Text};
use owc::Limits;
use owc::display::{
    Theme, format_bytes, format_bytes_opt, format_cpu, format_cpu_millicores, parse_cpu_cores,
    parse_gib_bytes, short_id, terminal_prose_width, wrap_prose, write_stderr, write_stdout,
};
use owc::format::start_command_hint;
use owc::network::{Joined, Membership, Network, Protection, SOLO_REFUSAL};
use owc_control::remote::{self, Computer, PeerState, Remote};
use owc_control::{Contribution, MAX_INVITATION, check_network_name, check_socket_path, peer_dir};
use owc_keys::FleetSecret;
use rustix::fs::{CWD, RenameFlags, renameat_with};
use serde_json::json;
use tokio::time::{Duration, timeout};

use owc::solo_import::{SoloImportManifest, seal_solo_store, staged_dir, write_manifest};

use super::replace::{self, Found};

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
        if saved.solo {
            return Err(SOLO_REFUSAL.into());
        }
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
            let theme = Theme::for_stderr();
            let width = terminal_prose_width(true);
            let mut check = remote::check_remote(self.destination.clone()).await?;
            if !check.computer.installed {
                let question = format!(
                    "Install owc {} in {}:.local/bin for {}?",
                    check.version, self.destination, check.computer.user
                );
                if !ask_confirm(&question, &theme)? {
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
            write_stderr(&wrap_prose(
                &format!(
                    "Add {} as {} in {}/.local/share/owc. This sends your fleet secret over SSH and starts a new peer there.",
                    self.destination, check.computer.user, check.computer.home
                ),
                width,
            ));
            confirm(
                name,
                &check.recommended.ok_or(remote::INVALID)?,
                &mut self.limits,
                "Add and start peer",
                "the peer’s computer",
                &theme,
                width,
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
                format!(
                    "{} Added peer {} to {name}. Looking for other peers.",
                    Theme::for_stdout().ok("✓"),
                    short_id(&peer.peer_id)
                )
            }))
        }).await.map_err(|_| remote::LOST)?
    }
}

fn render_config(theme: &Theme) -> RenderConfig<'static> {
    if theme.is_colored() {
        RenderConfig::default_colored()
    } else {
        RenderConfig::empty()
            .with_prompt_prefix(Styled::new("?"))
            .with_answered_prompt_prefix(Styled::new("✓"))
            .with_highlighted_option_prefix(Styled::new(">"))
    }
}

fn map_inquire_error(error: InquireError) -> String {
    match error {
        InquireError::OperationCanceled | InquireError::OperationInterrupted => {
            "setup cancelled".into()
        }
        InquireError::NotTTY | InquireError::IO(_) => TERMINAL.into(),
        other => other.to_string(),
    }
}

fn ask_text(message: &str, theme: &Theme) -> Result<String, String> {
    if !io::stderr().is_terminal() {
        return Err(TERMINAL.into());
    }
    Text::new(message)
        .with_render_config(render_config(theme))
        .prompt()
        .map(|s| s.trim().to_owned())
        .map_err(map_inquire_error)
}

pub(super) fn ask_confirm(message: &str, theme: &Theme) -> Result<bool, String> {
    if !io::stderr().is_terminal() {
        return Err(TERMINAL.into());
    }
    Confirm::new(message)
        .with_default(false)
        .with_render_config(render_config(theme))
        .prompt()
        .map_err(map_inquire_error)
}

fn ask_select(message: &str, options: Vec<&str>, theme: &Theme) -> Result<usize, String> {
    if !io::stderr().is_terminal() {
        return Err(TERMINAL.into());
    }
    Select::new(message, options)
        .without_filtering()
        .with_render_config(render_config(theme))
        .raw_prompt()
        .map(|choice| choice.index)
        .map_err(map_inquire_error)
}

fn effective_amount(recommended: Option<u64>, limit: Option<u64>) -> Option<u64> {
    recommended.map(|n| n.min(limit.unwrap_or(u64::MAX)))
}

fn edit(
    recommended: &Contribution,
    limits: &mut Limits,
    width: usize,
    theme: &Theme,
    mut ask: impl FnMut(&str) -> Result<String, String>,
    mut save_prompt: impl FnMut() -> Result<bool, String>,
) -> Result<(), String> {
    write_stderr(&format!(
        "\n{}\n{}",
        theme.heading("Edit contribution"),
        wrap_prose(
            "Limits can only reduce the recommendations. Press Enter to keep a value, or enter c to cancel.",
            width,
        )
    ));
    let mut draft = limits.clone();
    loop {
        let current = effective_amount(recommended.cpu_millicores, draft.cpu_millicores);
        let label = format!(
            "CPU in cores (max {}, current {}):",
            format_cpu(recommended.cpu_millicores),
            format_cpu(current)
        );
        let answer = ask(&label)?;
        if answer.is_empty() {
            break;
        }
        if answer.eq_ignore_ascii_case("c") {
            return Ok(());
        }
        let Some(n) = parse_cpu_cores(&answer) else {
            write_stderr("Enter a number of cores greater than zero (for example, 0.5 or 2).");
            continue;
        };
        draft.cpu_millicores = match recommended.cpu_millicores {
            Some(max) if n == max => None,
            Some(max) if n > max && format_cpu_millicores(n) == format_cpu_millicores(max) => None,
            Some(max) if n > max => {
                write_stderr(&format!(
                    "Enter at most {} for CPU.",
                    format_cpu_millicores(max)
                ));
                continue;
            }
            _ => Some(n),
        };
        break;
    }

    for (name, field, recommendation, persist) in [
        (
            "Memory",
            &mut draft.memory_bytes,
            recommended.memory_bytes,
            false,
        ),
        (
            "Storage",
            &mut draft.disk_bytes,
            recommended.disk_bytes,
            true,
        ),
    ] {
        loop {
            let current = effective_amount(recommendation, *field);
            let label = format!(
                "{name} in GiB (max {}, current {}):",
                format_bytes_opt(recommendation),
                format_bytes_opt(current)
            );
            let answer = ask(&label)?;
            if answer.is_empty() {
                break;
            }
            if answer.eq_ignore_ascii_case("c") {
                return Ok(());
            }
            let Some(n) = parse_gib_bytes(&answer) else {
                write_stderr(&format!(
                    "Enter an amount greater than zero in GiB for {name} (for example, 0.5, 2, or 512 MiB)."
                ));
                continue;
            };
            *field = match recommendation {
                Some(max) if n == max => persist.then_some(max),
                Some(max) if n > max && format_bytes(n) == format_bytes(max) => {
                    persist.then_some(max)
                }
                Some(max) if n > max => {
                    write_stderr(&format!("Enter at most {} for {name}.", format_bytes(max)));
                    continue;
                }
                _ => Some(n),
            };
            break;
        }
    }

    if save_prompt()? {
        *limits = draft;
    }
    Ok(())
}

fn confirm(
    name: &str,
    recommended: &Contribution,
    limits: &mut Limits,
    action_label: &str,
    computer_label: &str,
    theme: &Theme,
    width: usize,
) -> Result<(), String> {
    write_stderr(&format!(
        "\n{}\n{}",
        theme.heading("What this peer does"),
        wrap_prose(
            "The peer can fetch and index public pages, help answer queries, and store and share pages.\n\nPeers can pass on signed reports of your peer and fleet IDs, contribution, IP country when known and OWC CPU, memory and storage usage while the report stays on the board. IP Geolocation by DB-IP (https://db-ip.com/).",
            width,
        )
    ));
    let default_storage = recommended.disk_bytes.filter(|n| *n > 0);
    loop {
        let custom = limits.cpu_millicores.is_some()
            || limits.memory_bytes.is_some()
            || limits
                .disk_bytes
                .is_some_and(|n| Some(n) != default_storage);
        let section_title = if custom {
            format!("Contribution to {name} (custom limits)")
        } else {
            format!("Recommended contribution to {name} (based on {computer_label})")
        };
        let cpu = format_cpu(effective_amount(
            recommended.cpu_millicores,
            limits.cpu_millicores,
        ));
        let memory = format_bytes_opt(effective_amount(
            recommended.memory_bytes,
            limits.memory_bytes,
        ));
        let storage = format_bytes_opt(effective_amount(recommended.disk_bytes, limits.disk_bytes));
        write_stderr(&format!(
            "\n{}\n  CPU:      {cpu}\n  Memory:   {memory}\n  Storage:  {storage}\n",
            theme.heading(section_title)
        ));
        let options = if custom {
            vec![
                action_label,
                "Edit contribution",
                "Restore recommendations",
                "Cancel",
            ]
        } else {
            vec![action_label, "Edit contribution", "Cancel"]
        };
        let choice = ask_select("What would you like to do?", options, theme)?;
        match (custom, choice) {
            (_, 0) => {
                if let Some(rec) = default_storage {
                    limits.disk_bytes = Some(limits.disk_bytes.map_or(rec, |cap| cap.min(rec)));
                }
                return Ok(());
            }
            (_, 1) => edit(
                recommended,
                limits,
                width,
                theme,
                |label| ask_text(label, theme),
                || ask_confirm("Save changes?", theme),
            )?,
            (true, 2) => {
                *limits = Limits {
                    disk_bytes: default_storage,
                    ..Limits::default()
                };
            }
            _ => return Err("setup cancelled".into()),
        }
    }
}

impl Start {
    pub async fn create(
        self,
        data: &Path,
        data_flag: Option<&Path>,
        name: Option<String>,
        protection: Protection,
        solo: bool,
    ) -> Result<Option<String>, String> {
        let existing = replace::found(data)?;
        if !solo
            && !self.replace
            && let Some(found) = &existing
            && found.is_solo()
        {
            return self
                .promote_solo(data, data_flag, name, protection, found)
                .await;
        }
        let theme = Theme::for_stderr();
        let name = if solo {
            None
        } else {
            match name {
                None if !self.yes && !self.review => Some(ask_text("Network name:", &theme)?),
                other => other,
            }
        };
        let fingerprint = blake3::hash(&serde_json::to_vec(&(&name, protection, solo)).unwrap());
        let network = Network::create(name, protection)?;
        self.finish(
            data,
            data_flag,
            Joined {
                network,
                fleet: None,
            },
            if solo { "solo" } else { "create" },
            fingerprint,
            existing,
            solo,
        )
        .await
    }

    async fn promote_solo(
        mut self,
        data: &Path,
        data_flag: Option<&Path>,
        name: Option<String>,
        protection: Protection,
        found: &Found,
    ) -> Result<Option<String>, String> {
        let folder = peer_dir(data);
        let (mut saved, _) = Membership::load(&folder)?;
        if !saved.solo {
            return Err("this peer is already in a network".into());
        }
        if protection != saved.network.protection {
            return Err(
                "cannot change network protection settings when starting a network from solo mode"
                    .into(),
            );
        }
        let theme = Theme::for_stderr();
        let name = match name {
            None if !self.yes && !self.review => Some(ask_text("Network name:", &theme)?),
            other => other,
        };
        if let Some(label) = &name {
            check_network_name(label)?;
        }
        let label = super::reads::network_label(name.as_deref());
        let fingerprint = blake3::hash(
            &serde_json::to_vec(&("promote", &name, protection, found.key())).unwrap(),
        );
        let recommended = Limits::recommended(data);
        if self.review {
            return Ok(Some(
                json!({
                    "name": label,
                    "action": "promote",
                    "recommended": recommended,
                    "fingerprint": fingerprint.to_string(),
                    "replaces": null,
                })
                .to_string(),
            ));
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
        let stderr_tty = io::stderr().is_terminal();
        let stderr_theme = Theme::for_stderr();
        let width = terminal_prose_width(stderr_tty);
        if !self.yes {
            if !stderr_tty {
                return Err(TERMINAL.into());
            }
            write_stderr(&format!(
                "\n{}\n{}",
                stderr_theme.heading(label),
                wrap_prose(
                    "Start a new network and fleet using your captures, crawls and saved views.",
                    width
                )
            ));
            let action_label = if self.no_start {
                "Promote peer"
            } else {
                "Start network"
            };
            confirm(
                label,
                &recommended,
                &mut self.limits,
                action_label,
                "this computer",
                &stderr_theme,
                width,
            )?;
        }
        let existing_limits = Limits::read(&folder).unwrap_or_default();
        if self.yes && self.reviewed.is_none() {
            self.limits.cpu_millicores = self
                .limits
                .cpu_millicores
                .or(existing_limits.cpu_millicores);
            self.limits.memory_bytes = self.limits.memory_bytes.or(existing_limits.memory_bytes);
            self.limits.disk_bytes = self.limits.disk_bytes.or(existing_limits.disk_bytes);
        }
        if let Some(cap) = self.limits.disk_bytes {
            if recommended.disk_bytes.is_none_or(|rec| cap > rec)
                && existing_limits.disk_bytes != Some(cap)
            {
                return Err("storage limit exceeds the recommended contribution".into());
            }
        } else if let Some(rec) = recommended.disk_bytes.filter(|n| *n > 0) {
            self.limits.disk_bytes = Some(rec);
        }
        if !self.no_start {
            check_socket_path(&folder).map_err(|e| e.to_string())?;
        }
        let setup_lock = replace::lock_setup(data)?;
        let lock = replace::stop_and_lock(data, found).await?;
        saved.promote(&folder, name)?;
        if self.limits != existing_limits && self.limits != Limits::default() {
            self.limits.replace(&folder).map_err(|e| e.to_string())?;
        }
        drop(lock);
        drop(setup_lock);
        let result = if self.no_start {
            let stdout_theme = Theme::for_stdout();
            Some(format!(
                "{} Network started ({} · peer {} · stopped)\nStart it with `{}`.",
                stdout_theme.ok("✓"),
                super::reads::network_heading(saved.network.name.as_deref(), &saved.network.id()),
                short_id(&saved.peer.to_string()),
                start_command_hint(data_flag),
            ))
        } else {
            let peers = if self.reviewed.is_some() {
                super::Peers::Unwatched
            } else {
                super::Peers::Known
            };
            super::run_peer_start(data, peers).await.map_err(|e| {
                format!(
                    "network started; check `owc status` and use `owc peer start` if stopped, not setup: {e}"
                )
            })?
        };
        if self.reviewed.is_some() {
            return Ok(Some(saved.peer.to_string()));
        }
        if let Some(output) = result {
            write_stdout(&output);
        }
        let warning = wrap_prose(
            "Warning: save your fleet secret somewhere safe away from this computer with `owc fleet backup <file>`. Anyone with it can act as your fleet. OWC cannot recover it for you.",
            width,
        );
        write_stderr(&format!("\n{}", stderr_theme.warn(warning)));
        Ok(None)
    }

    pub async fn join(
        self,
        data: &Path,
        data_flag: Option<&Path>,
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
            if !io::stdin().is_terminal() || (!self.yes && !io::stderr().is_terminal()) {
                return Err(TERMINAL.into());
            }
            rpassword::prompt_password("Paste invitation (hidden): ")
                .map_err(|_| "could not read the invitation")?
        };
        let ticket = ticket.trim();
        let mut joined = Network::join(ticket)?;
        if !self.review && self.reviewed.is_none() {
            let theme = Theme::for_stderr();
            write_stderr(&format!("{} Invitation read", theme.ok("✓")));
        }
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
        self.finish(
            data,
            data_flag,
            joined,
            action,
            fingerprint.finalize(),
            existing,
            false,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn finish(
        mut self,
        data: &Path,
        data_flag: Option<&Path>,
        joined: Joined,
        action: &str,
        fingerprint: blake3::Hash,
        existing: Option<Found>,
        solo: bool,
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
        let migrating_solo =
            !solo && !self.replace && existing.as_ref().is_some_and(Found::is_solo);
        if migrating_solo && staged_dir(data).try_exists().map_err(|e| e.to_string())? {
            return Err(
                "a previous solo import is still in progress; wait for it to finish before joining another network"
                    .into(),
            );
        }
        if let Some(found) = &existing
            && !migrating_solo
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
            let replaces = if migrating_solo {
                None
            } else {
                existing.as_ref().map(Found::json)
            };
            let migrates_solo = existing.as_ref().filter(|_| migrating_solo).map(|found| {
                json!({
                    "archiveFiles": found.archive_files(),
                    "archiveBytes": found.archive_bytes(),
                })
            });
            return Ok(Some(
                json!({
                    "name": name,
                    "action": action,
                    "recommended": recommended,
                    "fingerprint": fingerprint.to_string(),
                    "replaces": replaces,
                    "migratesSolo": migrates_solo,
                })
                .to_string(),
            ));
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
        let stderr_tty = io::stderr().is_terminal();
        let stderr_theme = Theme::for_stderr();
        let width = terminal_prose_width(stderr_tty);
        if !self.yes {
            if !stderr_tty {
                return Err(TERMINAL.into());
            }
            let summary = match action {
                "solo" => "Start in solo mode on this computer without networking.",
                "create" => "Start a new network and fleet.",
                "network" => "Join with your own new fleet.",
                "recover" => {
                    "Recover your fleet with a new peer ID. This does not restore lost files."
                }
                _ => "Join the sender’s fleet. Only use this on your own computers.",
            };
            write_stderr(&format!(
                "\n{}\n{}",
                stderr_theme.heading(name),
                wrap_prose(summary, width)
            ));
            if let Some(found) = &existing {
                if migrating_solo {
                    write_stderr(&format!(
                        "\n{}",
                        stderr_theme.muted(wrap_prose(
                            "Your captures and saved views will automatically move into this network. Crawl history won’t transfer.",
                            width
                        ))
                    ));
                } else {
                    write_stderr(&format!(
                        "\n{}",
                        stderr_theme.warn(wrap_prose(&found.describe(), width))
                    ));
                    if !ask_confirm("Delete it and continue?", &stderr_theme)? {
                        return Err("setup cancelled; nothing was deleted".into());
                    }
                }
            }
            let action_label = if self.no_start {
                "Create peer"
            } else {
                "Start peer"
            };
            confirm(
                name,
                &recommended,
                &mut self.limits,
                action_label,
                "this computer",
                &stderr_theme,
                width,
            )?;
        }
        if let Some(cap) = self.limits.disk_bytes {
            if recommended.disk_bytes.is_none_or(|rec| cap > rec) {
                return Err("storage limit exceeds the recommended contribution".into());
            }
        } else if let Some(rec) = recommended.disk_bytes.filter(|n| *n > 0) {
            self.limits.disk_bytes = Some(rec);
        }
        if !self.no_start {
            check_socket_path(&folder).map_err(|e| e.to_string())?;
        }
        let saved = if migrating_solo {
            let found = existing.as_ref().unwrap();
            let setup_lock = replace::lock_setup(data)?;
            let staged = staged_dir(data);
            if staged.try_exists().map_err(|e| e.to_string())? {
                return Err(
                    "a previous solo import is still in progress; wait for it to finish before joining another network"
                        .into(),
                );
            }
            let lock = replace::stop_and_lock(data, found).await?;
            let (source_saved, _) = Membership::load(&folder)?;
            if !source_saved.solo {
                return Err("the data folder changed since the review; review again".into());
            }
            let stage = tempfile::Builder::new()
                .prefix(replace::STAGE_PREFIX)
                .permissions(fs::Permissions::from_mode(0o700))
                .tempdir_in(data)
                .map_err(|e| e.to_string())?;
            self.limits.save(stage.path()).map_err(|e| e.to_string())?;
            let target_saved = match fleet {
                Some(fleet) => network.initialise_fleet(stage.path(), fleet),
                None => network.initialise(stage.path()),
            }
            .map_err(|e| e.to_string())?;
            drop(lock);
            seal_solo_store(&folder)?;
            let manifest = SoloImportManifest {
                source_peer: source_saved.peer,
                source_network_id: source_saved.network.network_id(),
                target_peer: target_saved.peer,
                target_network_id: target_saved.network.network_id(),
                target_fleet_id: target_saved.fleet_id,
                views_done: false,
                skipped_views: Vec::new(),
                total_captures: 0,
                imported_captures: 0,
            };
            write_manifest(&folder, &manifest)?;
            let stage_path = stage.keep();
            if let Err(error) = renameat_with(CWD, &folder, CWD, &staged, RenameFlags::NOREPLACE) {
                let _ = fs::remove_dir_all(&stage_path);
                return Err(format!("could not stage solo peer: {error}"));
            }
            let _ = File::open(data).and_then(|dir| dir.sync_all());
            if let Err(error) =
                renameat_with(CWD, &stage_path, CWD, &folder, RenameFlags::NOREPLACE)
            {
                let _ = fs::rename(&staged, &folder);
                let _ = owc::solo_import::remove_manifest(&folder);
                let _ = fs::remove_dir_all(&stage_path);
                let _ = File::open(data).and_then(|dir| dir.sync_all());
                return Err(format!("could not install joined peer: {error}"));
            }
            File::open(data)
                .and_then(|dir| dir.sync_all())
                .map_err(|e| format!("peer created; check `owc status` before continuing: {e}"))?;
            drop(setup_lock);
            target_saved
        } else {
            let setup_lock = replace::lock_setup(data)?;
            let stage = tempfile::Builder::new()
                .prefix(replace::STAGE_PREFIX)
                .permissions(fs::Permissions::from_mode(0o700))
                .tempdir_in(data)
                .map_err(|e| e.to_string())?;
            self.limits.save(stage.path()).map_err(|e| e.to_string())?;
            let saved = match fleet {
                Some(fleet) => network.initialise_fleet(stage.path(), fleet),
                None if solo => network.initialise_solo(stage.path()),
                None => network.initialise(stage.path()),
            }
            .map_err(|e| e.to_string())?;
            replace::install(data, existing.as_ref(), Some(stage)).await?;
            drop(setup_lock);
            saved
        };
        let result = if self.no_start {
            let stdout_theme = Theme::for_stdout();
            let heading = if solo {
                format!(
                    "{} Solo peer created (peer {} · stopped)",
                    stdout_theme.ok("✓"),
                    short_id(&saved.peer.to_string()),
                )
            } else {
                format!(
                    "{} Peer created ({} · peer {} · stopped)",
                    stdout_theme.ok("✓"),
                    super::reads::network_heading(
                        saved.network.name.as_deref(),
                        &saved.network.id()
                    ),
                    short_id(&saved.peer.to_string()),
                )
            };
            Some(format!(
                "{heading}\nStart it with `{}`.",
                start_command_hint(data_flag),
            ))
        } else {
            let peers = if self.reviewed.is_some() || solo {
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
        if let Some(output) = result {
            write_stdout(&output);
        }
        if matches!(action, "create" | "network") {
            let warning = wrap_prose(
                "Warning: save your fleet secret somewhere safe away from this computer with `owc fleet backup <file>`. Anyone with it can act as your fleet. OWC cannot recover it for you.",
                width,
            );
            write_stderr(&format!("\n{}", stderr_theme.warn(warning)));
        } else if action == "fleet" {
            let warning = wrap_prose(
                "Warning: keep the fleet secret private. Delete both copies of the fleet invitation.",
                width,
            );
            write_stderr(&format!("\n{}", stderr_theme.warn(warning)));
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn failing_to_prepare_the_new_peer_leaves_the_old_one_in_place() {
        let data = tempfile::tempdir_in("/tmp").unwrap();
        let folder = peer_dir(data.path());
        fs::create_dir(&folder).unwrap();
        let old = Network::create(None, Protection::default())
            .unwrap()
            .initialise(&folder)
            .unwrap();
        let start = Start {
            yes: true,
            replace: true,
            no_start: true,
            limits: Limits::default(),
            review: false,
            reviewed: None,
        };
        let joined = Joined {
            network: Network::create(None, Protection::default()).unwrap(),
            fleet: Some(FleetSecret::generate([0; 32])),
        };
        let existing = replace::found(data.path()).unwrap();
        let error = start
            .finish(
                data.path(),
                None,
                joined,
                "fleet",
                blake3::hash(b"test"),
                existing,
                false,
            )
            .await
            .unwrap_err();
        assert!(error.contains("different network"), "{error}");
        assert_eq!(Membership::load(&folder).unwrap().0.peer, old.peer);
        assert_eq!(fs::read_dir(data.path()).unwrap().count(), 1);
    }

    #[test]
    fn contribution_edits_accept_decimal_human_units_retry_above_recommendation_and_restore_at_max()
    {
        let recommended = Contribution {
            cpu_millicores: Some(2_000),
            memory_bytes: Some(3_543_348_019),
            disk_bytes: Some(100 << 30),
            ..Contribution::default()
        };
        let mut limits = Limits::default();
        let plain = Theme::plain();
        let mut answers = ["2.5", "0", "0.5", "0", "4", "512 MiB", "0", "40"].into_iter();
        edit(
            &recommended,
            &mut limits,
            80,
            &plain,
            |_| Ok(answers.next().unwrap().to_owned()),
            || Ok(true),
        )
        .unwrap();
        assert_eq!(limits.cpu_millicores, Some(500));
        assert_eq!(limits.memory_bytes, Some(512 << 20));
        assert_eq!(limits.disk_bytes, Some(40 << 30));

        let mut answers = ["2", "3.3", "100"].into_iter();
        edit(
            &recommended,
            &mut limits,
            80,
            &plain,
            |_| Ok(answers.next().unwrap().to_owned()),
            || Ok(true),
        )
        .unwrap();
        assert_eq!(limits.cpu_millicores, None);
        assert_eq!(limits.memory_bytes, None);
        assert_eq!(limits.disk_bytes, Some(100 << 30));
    }

    #[test]
    fn contribution_edits_keep_explicit_lower_limits_that_round_to_the_same_display_text() {
        let max_cpu = 10_290;
        let max_mem = parse_gib_bytes("3.29").unwrap();
        let max_disk = parse_gib_bytes("186.89").unwrap();
        assert_eq!(format_cpu_millicores(max_cpu), "10.3 cores");
        assert_eq!(format_bytes(max_mem), "3.3 GiB");
        assert_eq!(format_bytes(max_disk), "186.9 GiB");

        let recommended = Contribution {
            cpu_millicores: Some(max_cpu),
            memory_bytes: Some(max_mem),
            disk_bytes: Some(max_disk),
            ..Contribution::default()
        };
        let mut limits = Limits::default();
        let plain = Theme::plain();
        let mut answers = ["10.26", "3.26", "186.86"].into_iter();
        edit(
            &recommended,
            &mut limits,
            80,
            &plain,
            |_| Ok(answers.next().unwrap().to_owned()),
            || Ok(true),
        )
        .unwrap();
        assert_eq!(limits.cpu_millicores, Some(10_260));
        assert_eq!(limits.memory_bytes, parse_gib_bytes("3.26"));
        assert_eq!(limits.disk_bytes, parse_gib_bytes("186.86"));

        let mut answers = ["10.3", "3.3", "186.9"].into_iter();
        edit(
            &recommended,
            &mut limits,
            80,
            &plain,
            |_| Ok(answers.next().unwrap().to_owned()),
            || Ok(true),
        )
        .unwrap();
        assert_eq!(limits.cpu_millicores, None);
        assert_eq!(limits.memory_bytes, None);
        assert_eq!(limits.disk_bytes, Some(max_disk));
    }
}
