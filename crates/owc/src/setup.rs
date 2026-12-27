use std::fs::{self, File, OpenOptions};
use std::io::{self, IsTerminal, Read};
use std::os::fd::{AsFd, BorrowedFd};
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
use owc::network::{Joined, Membership, Network};
use owc_control::{
    Contribution, MAX_INVITATION_INPUT, check_network_name, check_socket_path, peer_dir,
};
use owc_keys::FleetSecret;
use rustix::fs::{CWD, RenameFlags, renameat_with};
use rustix::termios::{self, OptionalActions, SpecialCodeIndex, Termios};
use serde_json::json;
use zeroize::Zeroizing;

use owc::moving::{MoveManifest, seal_store, staged_dir, write_manifest};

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
    #[arg(long, help = "Delete the old peer even if pages would be lost")]
    discard: bool,
    #[command(flatten)]
    limits: Limits,
    #[arg(long, hide = true, conflicts_with = "yes")]
    review: bool,
    #[arg(long, hide = true, requires = "yes")]
    reviewed: Option<String>,
    #[arg(long, hide = true, requires = "yes")]
    again: bool,
    #[arg(skip)]
    quiet: bool,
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

fn write_all_fd(fd: BorrowedFd<'_>, mut data: &[u8]) -> io::Result<()> {
    while !data.is_empty() {
        match rustix::io::write(fd, data) {
            Ok(0) => return Err(io::Error::from(io::ErrorKind::WriteZero)),
            Ok(n) => data = &data[n..],
            Err(rustix::io::Errno::INTR) => continue,
            Err(err) => return Err(err.into()),
        }
    }
    Ok(())
}

fn push_byte(buffer: &mut Vec<u8>, too_long: &mut bool, byte: u8) {
    if buffer.len() < MAX_INVITATION_INPUT {
        buffer.push(byte);
    } else {
        *too_long = true;
    }
}

fn pop_utf8_char(buffer: &mut Vec<u8>) {
    while let Some(byte) = buffer.pop() {
        if (byte & 0b1100_0000) != 0b1000_0000 {
            break;
        }
    }
}

fn prompt_invitation() -> Result<Zeroizing<String>, String> {
    const BRACKETED_START: &[u8] = b"\x1b[200~";
    const BRACKETED_END: &[u8] = b"\x1b[201~";

    struct TerminalGuard<'a> {
        input: BorrowedFd<'a>,
        output: BorrowedFd<'a>,
        original: Termios,
        bracketed: bool,
    }

    impl Drop for TerminalGuard<'_> {
        fn drop(&mut self) {
            if self.bracketed {
                let _ = write_all_fd(self.output, b"\x1b[?2004l");
            }
            let _ = termios::tcsetattr(self.input, OptionalActions::Now, &self.original);
            let _ = write_all_fd(self.output, b"\n");
        }
    }

    enum Escape {
        None,
        Prefix(Vec<u8>),
        Csi,
    }

    let tty = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .ok();
    let stdin = io::stdin();
    let stderr = io::stderr();
    let (input_fd, output_fd) = match &tty {
        Some(file) => (file.as_fd(), file.as_fd()),
        None => (stdin.as_fd(), stderr.as_fd()),
    };

    write_all_fd(output_fd, b"Paste invitation (hidden): ")
        .map_err(|_| "could not read the invitation")?;

    let original = termios::tcgetattr(input_fd).map_err(|_| "could not read the invitation")?;
    let mut raw = original.clone();
    raw.make_raw();
    raw.special_codes[SpecialCodeIndex::VMIN] = 1;
    raw.special_codes[SpecialCodeIndex::VTIME] = 0;
    termios::tcsetattr(input_fd, OptionalActions::Now, &raw)
        .map_err(|_| "could not read the invitation")?;

    let bracketed = write_all_fd(output_fd, b"\x1b[?2004h").is_ok();
    let _guard = TerminalGuard {
        input: input_fd,
        output: output_fd,
        original,
        bracketed,
    };

    let mut timed = false;
    let mut in_paste = false;
    let mut ended_with_newline = false;
    let mut too_long = false;
    let mut escape = Escape::None;
    let mut buf = Zeroizing::new(Vec::new());
    let mut chunk = Zeroizing::new([0u8; 4096]);

    loop {
        let want_timed = !in_paste && ended_with_newline;
        if want_timed != timed {
            raw.special_codes[SpecialCodeIndex::VMIN] = u8::from(!want_timed);
            raw.special_codes[SpecialCodeIndex::VTIME] = u8::from(want_timed);
            termios::tcsetattr(input_fd, OptionalActions::Now, &raw)
                .map_err(|_| "could not read the invitation")?;
            timed = want_timed;
        }
        let n = match rustix::io::read(input_fd, &mut chunk[..]) {
            Ok(0) => {
                if timed {
                    break;
                }
                if buf.is_empty() && !too_long {
                    return Err("setup cancelled".into());
                }
                break;
            }
            Ok(n) => n,
            Err(rustix::io::Errno::INTR) => continue,
            Err(_) => return Err("could not read the invitation".into()),
        };

        let mut done = false;
        for &byte in &chunk[..n] {
            if byte == 0x03 {
                return Err("setup cancelled".into());
            }
            if in_paste {
                match &mut escape {
                    Escape::None => {
                        if byte == 0x1b {
                            escape = Escape::Prefix(vec![0x1b]);
                        } else {
                            push_byte(&mut buf, &mut too_long, byte);
                        }
                    }
                    Escape::Prefix(seq) => {
                        seq.push(byte);
                        if seq.as_slice() == BRACKETED_END {
                            escape = Escape::None;
                            in_paste = false;
                        } else if !BRACKETED_END.starts_with(seq) {
                            let mut flushed = std::mem::take(seq);
                            if flushed.last() == Some(&0x1b) {
                                flushed.pop();
                                for b in flushed {
                                    push_byte(&mut buf, &mut too_long, b);
                                }
                                *seq = vec![0x1b];
                            } else {
                                for b in flushed {
                                    push_byte(&mut buf, &mut too_long, b);
                                }
                                escape = Escape::None;
                            }
                        }
                    }
                    Escape::Csi => escape = Escape::None,
                }
                continue;
            }

            match &mut escape {
                Escape::Csi => {
                    if (0x40..=0x7e).contains(&byte) {
                        escape = Escape::None;
                    }
                }
                Escape::Prefix(seq) => {
                    seq.push(byte);
                    if seq.as_slice() == BRACKETED_START {
                        escape = Escape::None;
                        in_paste = true;
                        ended_with_newline = false;
                    } else if BRACKETED_START.starts_with(seq) {
                    } else if seq.starts_with(b"\x1b[") {
                        escape = if (0x40..=0x7e).contains(&byte) {
                            Escape::None
                        } else {
                            Escape::Csi
                        };
                    } else if byte == 0x1b {
                        *seq = vec![0x1b];
                    } else {
                        escape = Escape::None;
                    }
                }
                Escape::None => match byte {
                    0x04 => {
                        if buf.is_empty() && !too_long {
                            return Err("setup cancelled".into());
                        }
                        done = true;
                        break;
                    }
                    0x1b => escape = Escape::Prefix(vec![0x1b]),
                    b'\r' | b'\n' => {
                        push_byte(&mut buf, &mut too_long, byte);
                        ended_with_newline = true;
                    }
                    0x08 | 0x7f => {
                        if !too_long {
                            pop_utf8_char(&mut buf);
                        }
                        ended_with_newline = false;
                    }
                    b'\t' | 0x20..=0x7e | 0x80..=0xff => {
                        push_byte(&mut buf, &mut too_long, byte);
                        ended_with_newline = false;
                    }
                    _ => {}
                },
            }
        }
        if done {
            break;
        }
    }

    if too_long {
        return Err("invitation too long".into());
    }
    let bytes = std::mem::take(&mut *buf);
    match String::from_utf8(bytes) {
        Ok(text) => Ok(Zeroizing::new(text)),
        Err(err) => {
            drop(Zeroizing::new(err.into_bytes()));
            Err("invalid invitation".into())
        }
    }
}

pub(super) fn ask_network_name(current: Option<String>) -> Result<String, String> {
    if !io::stderr().is_terminal() {
        return Err(TERMINAL.into());
    }
    let suggestion = current
        .or_else(owc_control::suggested_network_name)
        .unwrap_or_default();
    let name = Text::new("Network name:")
        .with_initial_value(&suggestion)
        .with_help_message(
            "People you invite will see this name. You can change it until another computer joins.",
        )
        .with_render_config(render_config(&Theme::for_stderr()))
        .prompt()
        .map_err(map_inquire_error)?;
    let name = name.trim();
    check_network_name(name)?;
    Ok(name.to_owned())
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

pub(super) fn ask_select(
    message: &str,
    options: Vec<&str>,
    theme: &Theme,
) -> Result<usize, String> {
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

pub(super) fn confirm(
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
            "The peer can fetch and index public pages, help answer queries, and store and share pages.\n\nPeers can pass on signed reports of your peer and fleet IDs, contribution, IP country when known, whether your address is known to belong to a data centre and OWC CPU, memory and storage usage while the report stays on the board. IP Geolocation by DB-IP (https://db-ip.com/).",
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
    pub fn quiet(limits: Limits, discard: bool) -> Self {
        Self {
            yes: true,
            no_start: false,
            replace: false,
            discard,
            limits,
            review: false,
            reviewed: None,
            again: false,
            quiet: true,
        }
    }

    pub async fn create(
        self,
        data: &Path,
        data_flag: Option<&Path>,
        name: Option<String>,
        solo: bool,
    ) -> Result<Option<String>, String> {
        let existing = replace::found(data)?;
        let name = match name {
            _ if solo => None,
            None if !self.yes && !self.review => Some(ask_network_name(None)?),
            other => other,
        };
        if !solo
            && !self.replace
            && let Some(found) = &existing
            && found.is_solo()
        {
            return self.promote_solo(data, data_flag, name, found).await;
        }
        let fingerprint = blake3::hash(&serde_json::to_vec(&(&name, solo)).unwrap());
        let network = Network::new(name)?;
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
        found: &Found,
    ) -> Result<Option<String>, String> {
        let folder = peer_dir(data);
        let (mut saved, _) = Membership::load(&folder)?;
        if !saved.solo {
            return Err("this peer is already in a network".into());
        }
        if let Some(label) = &name {
            check_network_name(label)?;
        }
        let label = super::reads::network_label(name.as_deref());
        let fingerprint =
            blake3::hash(&serde_json::to_vec(&("promote", &name, found.key())).unwrap());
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
        if self.yes {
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
            owc_control::service::disable_and_stop(data).map_err(|e| {
                format!("network started, but could not disable automatic startup: {e}")
            })?;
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
        if self.quiet || self.reviewed.is_some() {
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
            let mut text = Zeroizing::new(String::new());
            io::stdin()
                .take(MAX_INVITATION_INPUT as u64 + 1)
                .read_to_string(&mut text)
                .map_err(|_| "invalid invitation")?;
            if text.len() > MAX_INVITATION_INPUT {
                return Err("invitation too long".into());
            }
            text
        } else {
            if !io::stdin().is_terminal() || (!self.yes && !io::stderr().is_terminal()) {
                return Err(TERMINAL.into());
            }
            prompt_invitation()?
        };
        self.join_with(data, data_flag, &ticket, backup, existing)
            .await
    }

    pub async fn join_with(
        self,
        data: &Path,
        data_flag: Option<&Path>,
        ticket: &str,
        backup: Option<PathBuf>,
        existing: Option<Found>,
    ) -> Result<Option<String>, String> {
        let ticket = Network::clean_invitation(ticket)?;
        let mut joined = Network::join(&ticket)?;
        if !self.review && !self.quiet && self.reviewed.is_none() {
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

    async fn add_contacts(
        self,
        data: &Path,
        data_flag: Option<&Path>,
        saved: Membership,
        newer: Network,
        fingerprint: blake3::Hash,
        found: &Found,
    ) -> Result<Option<String>, String> {
        let fingerprint =
            blake3::hash(&[fingerprint.as_bytes(), found.key().as_bytes()].concat()).to_string();
        let quiet = self.quiet || self.reviewed.is_some();
        let mut preview = saved;
        let adds = preview.add_contacts(&newer);
        let name = super::reads::network_label(preview.network.name.as_deref());
        let nothing =
            format!("This computer already has the contacts in this invitation to {name}.");
        if self.review {
            if !adds {
                return Err(nothing);
            }
            return Ok(Some(
                json!({
                    "name": name,
                    "action": "contacts",
                    "recommended": Limits::recommended(data),
                    "fingerprint": fingerprint,
                    "replaces": null,
                })
                .to_string(),
            ));
        }
        if self.reviewed.as_ref().is_some_and(|id| *id != fingerprint) {
            return Err("the setup details changed; review again".into());
        }
        if !adds {
            let peer = preview.peer.to_string();
            return Ok(Some(if quiet { peer } else { nothing }));
        }
        if !self.yes
            && !ask_confirm(
                &format!("Add contacts to {name}? This restarts the peer."),
                &Theme::for_stderr(),
            )?
        {
            return Err("setup cancelled".into());
        }
        let folder = peer_dir(data);
        let setup_lock = replace::lock_setup(data)?;
        let lock = replace::stop_and_lock(data, found).await?;
        let (mut saved, _) = Membership::load(&folder)?;
        saved.add_contacts(&newer);
        saved.save(&folder)?;
        drop(lock);
        drop(setup_lock);
        let started = if self.no_start {
            owc_control::service::disable_and_stop(data).map_err(|e| {
                format!("contacts added, but could not disable automatic startup: {e}")
            })?;
            Some(format!(
                "Start it with `{}`.",
                start_command_hint(data_flag)
            ))
        } else {
            let peers = if quiet {
                super::Peers::Unwatched
            } else {
                super::Peers::Known
            };
            super::run_peer_start(data, peers)
                .await
                .map_err(|e| format!("contacts added; start the peer with `owc peer start`: {e}"))?
        };
        if quiet {
            return Ok(Some(saved.peer.to_string()));
        }
        Ok(Some(format!(
            "{} Contacts added. This peer keeps its ID, fleet, pages and saved views.\n{}",
            Theme::for_stdout().ok("✓"),
            started.unwrap_or_default()
        )))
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
        let name = if solo {
            "Solo mode"
        } else {
            super::reads::network_label(network.name.as_deref())
        };
        if let Some(current) = existing
            .as_ref()
            .and_then(|found| found.same_network(&network.id()))
            && !self.again
        {
            let (saved, _) = Membership::load(&folder)?;
            if fleet.is_some_and(|fleet| fleet.key.public() != saved.fleet_id) {
                return Err(format!(
                    "this computer’s peer is already in {current} with another fleet"
                ));
            }
            if self.replace || self.limits != Limits::default() {
                return Err(format!(
                    "this computer’s peer is already in {current}; a newer invitation only adds contacts to it"
                ));
            }
            let found = existing.as_ref().unwrap();
            return self
                .add_contacts(data, data_flag, saved, network, fingerprint, found)
                .await;
        }
        let moving = !self.replace
            && existing.as_ref().is_some_and(|found| {
                if solo {
                    found.is_removed()
                } else {
                    found.is_solo()
                        || found.is_removed()
                        || (action != "create" && found.is_readable())
                }
            });
        if moving
            && !existing.as_ref().is_some_and(Found::is_removed)
            && staged_dir(data).try_exists().map_err(|e| e.to_string())?
        {
            return Err(
                "this computer is still moving its pages from the last network; try again when it finishes"
                    .into(),
            );
        }
        let set_aside =
            !self.replace && existing.as_ref().is_some_and(|found| !found.is_readable());
        if let Some(found) = &existing
            && !moving
            && !set_aside
            && self.yes
            && !self.replace
        {
            return Err(format!(
                "{}\nKeep this peer with `owc peer start`, or try a new network in a different folder with `owc --data <folder> network create`.",
                found.describe()
            ));
        }
        let fingerprint = match &existing {
            Some(found) => blake3::hash(&[fingerprint.as_bytes(), found.key().as_bytes()].concat()),
            None => fingerprint,
        };
        let recommended = Limits::recommended(data);
        if self.review {
            let replaces = if moving || set_aside {
                None
            } else {
                existing.as_ref().map(Found::json)
            };
            let moves = existing.as_ref().filter(|_| moving).map(|found| {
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
                    "moves": moves,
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
            if !moving && self.limits.disk_bytes.is_none() && recommended.disk_bytes.is_some() {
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
                if moving {
                    let note = if solo {
                        "The pages your computers fetched and your saved views will move into solo mode. Pages other people fetched are not copied. Crawl history won’t transfer."
                    } else if found.is_removed()
                        && found.network_id() == Some(network.id().as_str())
                    {
                        "Your local captures and saved views will move back into this network with a new peer ID. Crawl history won’t transfer."
                    } else if found.is_removed() {
                        "The pages your computers fetched and your saved views will move into this network with a new peer ID. Pages other people fetched are not copied. Crawl history won’t transfer."
                    } else {
                        "The pages your computers fetched and your saved views will move into this network. Pages other people fetched stay in the old network. OWC checks that another computer there has them. Crawl history won’t transfer."
                    };
                    write_stderr(&format!(
                        "\n{}",
                        stderr_theme.muted(wrap_prose(note, width))
                    ));
                } else if !set_aside {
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
        if moving && self.yes {
            let kept = Limits::read(&folder).unwrap_or_default();
            let within = |limit: Option<u64>, max: Option<u64>| {
                limit.filter(|n| *n > 0 && max.is_some_and(|max| *n <= max))
            };
            self.limits.cpu_millicores = self
                .limits
                .cpu_millicores
                .or(within(kept.cpu_millicores, recommended.cpu_millicores));
            self.limits.memory_bytes = self
                .limits
                .memory_bytes
                .or(within(kept.memory_bytes, recommended.memory_bytes));
            self.limits.disk_bytes = self
                .limits
                .disk_bytes
                .or(within(kept.disk_bytes, recommended.disk_bytes));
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
        let saved = if moving {
            let found = existing.as_ref().unwrap();
            let mut handover = if found.is_solo() || found.is_removed() || self.again {
                None
            } else {
                found.hand_over(data, false, self.discard, true).await?
            };
            let setup_lock = replace::lock_setup(data)?;
            let staged = staged_dir(data);
            let staged_exists = staged.try_exists().map_err(|e| e.to_string())?;
            if staged_exists && !found.is_removed() {
                return Err(
                    "this computer is still moving its pages from the last network; try again when it finishes"
                        .into(),
                );
            }
            let lock = match handover.as_mut() {
                Some(done) => Some(replace::lock_handed_over(data, found, done).await?.0),
                None => replace::stop_and_lock(data, found).await?,
            };
            let (source_saved, _) = Membership::load(&folder)?;
            let stage = tempfile::Builder::new()
                .prefix(replace::STAGE_PREFIX)
                .permissions(fs::Permissions::from_mode(0o700))
                .tempdir_in(data)
                .map_err(|e| e.to_string())?;
            self.limits.save(stage.path()).map_err(|e| e.to_string())?;
            let target_saved = match fleet {
                Some(fleet) => network.initialise_fleet(stage.path(), fleet),
                None if solo => network.initialise_solo(stage.path()),
                None => network.initialise(stage.path()),
            }
            .map_err(|e| e.to_string())?;
            owc::moving::copy_views(&folder, stage.path())?;
            drop(lock);
            seal_store(&folder)?;
            let manifest = MoveManifest {
                source_peer: source_saved.peer,
                source_network_id: source_saved.network.network_id(),
                source_fleet_id: Some(source_saved.fleet_id),
                target_peer: target_saved.peer,
                target_network_id: target_saved.network.network_id(),
                target_fleet_id: target_saved.fleet_id,
                total_captures: 0,
                imported_captures: 0,
            };
            write_manifest(&folder, &manifest)?;
            let previous = folder.join(owc::moving::PREVIOUS_DIR);
            if staged_exists {
                if let Err(error) =
                    renameat_with(CWD, &staged, CWD, &previous, RenameFlags::NOREPLACE)
                {
                    let _ = owc::moving::remove_manifest(&folder);
                    return Err(format!("could not keep previous staged move: {error}"));
                }
                let _ = File::open(&folder).and_then(|dir| dir.sync_all());
                let _ = File::open(data).and_then(|dir| dir.sync_all());
            }
            let stage_path = stage.keep();
            if let Err(error) = renameat_with(CWD, &folder, CWD, &staged, RenameFlags::NOREPLACE) {
                if staged_exists {
                    let _ = fs::rename(&previous, &staged);
                    let _ = File::open(&folder).and_then(|dir| dir.sync_all());
                }
                let _ = owc::moving::remove_manifest(&folder);
                let _ = fs::remove_dir_all(&stage_path);
                let _ = File::open(data).and_then(|dir| dir.sync_all());
                return Err(format!("could not stage solo peer: {error}"));
            }
            let _ = File::open(data).and_then(|dir| dir.sync_all());
            if let Err(error) =
                renameat_with(CWD, &stage_path, CWD, &folder, RenameFlags::NOREPLACE)
            {
                let _ = fs::rename(&staged, &folder);
                if staged_exists {
                    let _ = fs::rename(&previous, &staged);
                    let _ = File::open(&folder).and_then(|dir| dir.sync_all());
                }
                let _ = owc::moving::remove_manifest(&folder);
                let _ = fs::remove_dir_all(&stage_path);
                let _ = File::open(data).and_then(|dir| dir.sync_all());
                return Err(format!("could not install joined peer: {error}"));
            }
            File::open(data)
                .and_then(|dir| dir.sync_all())
                .map_err(|e| format!("peer created; check `owc status` before continuing: {e}"))?;
            drop(setup_lock);
            super::computers::finish_handover(handover, true, false);
            target_saved
        } else {
            let mut handover = match &existing {
                Some(found) if !set_aside => {
                    if self.yes && self.reviewed.is_none() {
                        write_stderr(&stderr_theme.warn(found.describe()));
                    }
                    found.hand_over(data, false, self.discard, false).await?
                }
                _ => None,
            };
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
            let announced = replace::install(
                data,
                existing.as_ref(),
                Some(stage),
                set_aside,
                handover.as_mut(),
            )
            .await?;
            super::computers::finish_handover(handover, announced, false);
            drop(setup_lock);
            saved
        };
        let result = if self.no_start {
            owc_control::service::disable_and_stop(data).map_err(|e| {
                format!("peer created, but could not disable automatic startup: {e}")
            })?;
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
            } else {
                super::Peers::Known
            };
            super::run_peer_start(data, peers).await.map_err(|e| format!("peer created; check `owc status` and use `owc peer start` if stopped, not setup: {e}"))?
        };
        if self.quiet || self.reviewed.is_some() {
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
        let old = Network::new(None).unwrap().initialise(&folder).unwrap();
        let start = Start {
            yes: true,
            replace: true,
            discard: true,
            no_start: true,
            limits: Limits::default(),
            review: false,
            reviewed: None,
            again: false,
            quiet: false,
        };
        let joined = Joined {
            network: Network::new(None).unwrap(),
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
