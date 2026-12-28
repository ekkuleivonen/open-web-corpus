use std::collections::HashSet;
use std::io;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use comfy_table::{CellAlignment, ContentArrangement, Table, presets};
use owc::display::{
    Theme, count, display_id, format_bytes, format_bytes_opt, format_contribution_inline,
    format_cpu, format_cpu_millicores, format_relative_age, short_id, terminal_prose_width,
    wrap_prose,
};
use owc::format::start_command_hint;
use owc::network::Membership;
use owc_control::reports::{NetworkView, PeerReport};
use owc_control::{
    BrowserCheck, LockReason, QueryMode, QueryReply, QueryStatus, RecentLogs, StatusInfo, TimeOn,
    Uptime, ViewInfo,
};
use serde_json::{Map, Value, json};

use super::{PROBE_TIMEOUT, ProbeError, probe_status};

const TTY_BOARD_LIMIT: usize = 25;
const COMPACT_PEER_LIMIT: usize = 20;
const NOT_KNOWN_YET: &str = "not known yet";

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn query(reply: QueryReply, json_output: bool, is_tty: bool, theme: &Theme) -> String {
    let indexing_uncertain = !reply.status.is_complete();
    let (answered, expected, missing, captures_ready, captures_archived) = match &reply.status {
        QueryStatus::Local => (0, 0, Vec::new(), 0, 0),
        QueryStatus::Holders {
            answered,
            expected,
            missing,
            captures,
            ..
        } => (
            *answered,
            *expected,
            missing.clone(),
            captures.ready,
            captures.archived,
        ),
    };
    let status_text = reply.status.to_string();
    if json_output {
        return json!({
            "mode": reply.mode,
            "targetUrl": reply.target_url,
            "results": reply.results,
            "coverage": {
                "status": status_text,
                "handingOver": reply.status.handing_over(),
                "unconfirmedSegments": reply.status.segment_warning().is_some(),
                "differentIndexers": reply.status.indexer_warning().is_some(),
                "movingData": reply.status.moving_warning().is_some(),
                "uncheckedVersions": reply.status.version_warning().is_some(),
                "complete": !indexing_uncertain,
                "answered": answered,
                "expected": expected,
                "missing": missing,
                "capturesReady": captures_ready,
                "capturesArchived": captures_archived,
                "indexingUncertain": indexing_uncertain,
            },
        })
        .to_string();
    }
    let width = terminal_prose_width(is_tty);
    let mut sections = Vec::new();
    if reply.results.is_empty() {
        let empty = match reply.mode {
            QueryMode::Navigation => format!(
                "No captures of {} in the network yet.",
                reply.target_url.as_deref().unwrap_or_default()
            ),
            QueryMode::Search => "No matching pages.".to_owned(),
        };
        sections.push(empty);
    } else {
        for hit in &reply.results {
            let captures = count(hit.captures as usize, "capture", "captures");
            let mut lines = Vec::new();
            if let Some(title) = hit.title.as_deref() {
                lines.push(theme.heading(title));
                lines.push(format!(
                    "  {} · {} · {captures} · {}",
                    theme.accent(&hit.url),
                    hit.format,
                    hit.observed_at
                ));
            } else {
                lines.push(theme.heading(&hit.url));
                lines.push(format!(
                    "  {} · {captures} · {}",
                    hit.format, hit.observed_at
                ));
            }
            if let Some(snippet) = hit.snippet.as_deref() {
                let wrapped = wrap_prose(snippet, width.saturating_sub(2));
                for line in wrapped.lines() {
                    lines.push(format!("  {}", theme.muted(line)));
                }
            }
            sections.push(lines.join("\n"));
        }
    }
    let coverage_line = wrap_prose(&status_text, width);
    sections.push(if indexing_uncertain {
        theme.warn(coverage_line)
    } else {
        theme.muted(coverage_line)
    });
    sections.join("\n\n")
}

pub fn board(
    view: NetworkView,
    check: Option<&BrowserCheck>,
    json: bool,
    full: bool,
    all: bool,
    is_tty: bool,
    theme: &Theme,
) -> String {
    let clock = check.and_then(|check| check.clock_problem.as_deref());
    let caught_up = view.neighbours && !view.catching_up;
    if json {
        let board: Vec<_> = view
            .reports
            .iter()
            .map(|report| {
                json!({
                    "peerId": report.peer_id,
                    "fleetId": report.fleet_id,
                    "postedAtSeconds": report.published,
                    "storageOffered": report.contribution.disk_bytes,
                    "cpuMillicores": report.contribution.cpu_millicores,
                    "memoryBytes": report.contribution.memory_bytes,
                    "bytesStored": report.usage.stored_bytes,
                    "softwareVersion": report.software_version,
                    "rendersPages": report.renders_pages,
                    "lockReason": report.lock_reason,
                    "holdsArchive": report.holds_archive,
                    "holdsIndex": report.holds_index,
                    "displaced": report.displaced,
                    "notReady": report.not_ready,
                    "reliabilityStep": report.reliability_step,
                    "totalStep": report.total_step,
                    "totalBytes": report.total_step.map(owc_ranking::total_bytes),
                    "connection": report.connection,
                    "dataCentre": report.data_centre,
                    "slowDisk": report.slow_disk,
                })
            })
            .collect();
        return json!({
            "version": 1,
            "clockProblem": clock,
            "caughtUpWithNeighbour": caught_up,
            "lastMatchedNeighbourAtSeconds": view.last_board_match,
            "board": board,
        })
        .to_string();
    }
    let board = render_board(
        &view,
        full,
        all,
        is_tty,
        terminal_prose_width(is_tty),
        now_secs().saturating_add_signed(
            check
                .and_then(|check| check.clock_difference)
                .unwrap_or_default()
                .saturating_neg(),
        ),
        theme,
    );
    match clock {
        Some(problem) => format!("{board}\n\n{}", theme.warn(problem)),
        None => board,
    }
}

fn board_unavailable_reason(report: &PeerReport) -> Option<&'static str> {
    if report.renders_pages {
        return None;
    }
    Some(match report.lock_reason {
        Some(LockReason::WrongClock) => "wrong clock",
        Some(LockReason::NoInternet) => "no internet",
        Some(LockReason::RemovedFromNetwork) => "removed from the network",
        Some(LockReason::SandboxBlocked | LockReason::BrowserBroken) => "cannot render pages",
        None => "reason unknown",
    })
}

fn render_board(
    view: &NetworkView,
    full: bool,
    all: bool,
    is_tty: bool,
    width: usize,
    now: u64,
    theme: &Theme,
) -> String {
    let caught_up = view.neighbours && !view.catching_up;
    let own_fleet = view
        .reports
        .iter()
        .find(|report| report.peer_id == view.connected_peer)
        .map(|report| report.fleet_id.as_str());

    let mut sorted: Vec<&PeerReport> = view.reports.iter().collect();
    sorted.sort_by(|a, b| {
        let rank = |report: &PeerReport| {
            if report.peer_id == view.connected_peer {
                0u8
            } else if own_fleet.is_some_and(|fleet| fleet == report.fleet_id) {
                1u8
            } else {
                2u8
            }
        };
        rank(a)
            .cmp(&rank(b))
            .then_with(|| a.peer_id.cmp(&b.peer_id))
    });

    let total_peers = sorted.len();
    let fleets: HashSet<&str> = sorted
        .iter()
        .map(|report| report.fleet_id.as_str())
        .collect();
    let has_this_peer = sorted
        .iter()
        .any(|report| report.peer_id == view.connected_peer);
    let has_other_own_fleet = own_fleet.is_some_and(|fleet| {
        sorted
            .iter()
            .any(|report| report.peer_id != view.connected_peer && report.fleet_id == fleet)
    });

    let mut sections = Vec::new();
    if total_peers == 0 {
        sections.push(theme.muted("No peer reports on the board yet."));
    } else {
        let show_all = !is_tty || all || full || total_peers <= TTY_BOARD_LIMIT;
        let shown = if show_all {
            &sorted[..]
        } else {
            &sorted[..TTY_BOARD_LIMIT]
        };

        let mut table = Table::new();
        table
            .load_style(presets::NOTHING)
            .set_content_arrangement(ContentArrangement::Disabled);
        table.set_header([
            "Peer",
            "CPU",
            "Memory",
            "Storage",
            "Stored",
            "Version",
            "Connection",
            "Holds",
            "On",
            "Age",
        ]);

        for report in shown {
            let id = display_id(&report.peer_id, full);
            let mut peer_cell = if report.peer_id == view.connected_peer {
                format!("{id} *")
            } else if own_fleet.is_some_and(|fleet| fleet == report.fleet_id) {
                format!("{id} +")
            } else {
                id.to_owned()
            };
            let cores = report.contribution.cpu_millicores.map_or_else(
                || "—".into(),
                |cpu| {
                    format_cpu_millicores(cpu)
                        .replace(" cores", "")
                        .replace(" core", "")
                },
            );
            let memory = report
                .contribution
                .memory_bytes
                .map_or_else(|| "—".into(), format_bytes);
            let storage = report
                .contribution
                .disk_bytes
                .map_or_else(|| "—".into(), format_bytes);
            let stored = format_bytes(report.usage.stored_bytes);
            let version = report
                .software_version
                .as_deref()
                .map(|v| v.escape_default().to_string())
                .unwrap_or_else(|| "—".into());
            if !report.renders_pages {
                peer_cell.push('!');
            }
            if report.data_centre == Some(true) {
                peer_cell.push('#');
            }
            if report.slow_disk == Some(true) {
                peer_cell.push('~');
            }
            let connection = report
                .connection
                .map_or("—", |connection| connection.as_str());
            let held = |value, letter| match value {
                Some(true) => letter,
                Some(false) => '–',
                None => '?',
            };
            let archive = held(report.holds_archive, 'A');
            let index = held(report.holds_index, 'I');
            let displaced = if report.displaced == Some(true) {
                "D"
            } else {
                ""
            };
            let age = format_relative_age(report.published, now);
            let posted = match age.as_str() {
                "just now" => "now".into(),
                age => age.trim_end_matches(" ago").to_owned(),
            };
            table.add_row([
                peer_cell,
                cores,
                memory,
                storage,
                stored,
                version,
                connection.to_owned(),
                format!("{archive}{index}{displaced}"),
                report
                    .reliability_step
                    .map_or("?".into(), |step| step.to_string()),
                posted,
            ]);
        }

        for (index, column) in table.column_iter_mut().enumerate() {
            let right = if index == 9 { 0 } else { 1 };
            column.set_padding((0, right));
            if matches!(index, 1 | 2 | 3 | 4 | 8 | 9) {
                column.set_cell_alignment(CellAlignment::Right);
            }
        }

        let rendered = table.to_string();
        let mut table_lines: Vec<String> = rendered
            .lines()
            .map(|line| line.trim_end().to_owned())
            .collect();
        if let Some(header) = table_lines.first_mut() {
            *header = theme.heading(header.as_str());
        }
        sections.push(table_lines.join("\n"));
        let mut peer_notes = Vec::new();
        for report in shown {
            if let Some(reason) = board_unavailable_reason(report) {
                peer_notes.push(format!("{}  ! {reason}", display_id(&report.peer_id, full)));
            }
            if !report.not_ready.is_empty() {
                peer_notes.push(format!(
                    "{}  Not ready for {}",
                    display_id(&report.peer_id, full),
                    report.not_ready.join(", ")
                ));
            }
        }
        if !peer_notes.is_empty() {
            sections.push(peer_notes.join("\n"));
        }
        sections.push(theme.muted(
            "Holds: A archive, I index, – none, ? unknown\n\
             On: reliability step from 0 to 3, 3 for a peer that is nearly always on",
        ));
        if shown.iter().any(|report| !report.renders_pages) {
            sections.push(theme.muted("! does not dispatch or fetch (see reason above)"));
        }
        if shown.iter().any(|report| report.data_centre == Some(true)) {
            sections.push(theme.muted("# known to be in a data centre"));
        }
        if shown.iter().any(|report| report.displaced == Some(true)) {
            sections.push(theme.muted("D: still has sites for others, so data is moving"));
        }
        if shown.iter().any(|report| report.slow_disk == Some(true)) {
            sections.push(theme.muted("~ slow disk, so it gets fewer tables"));
        }

        if !show_all {
            let notice = wrap_prose(
                &format!(
                    "… showing {} of {} (use --all for every peer, --full for full IDs)",
                    shown.len(),
                    count(total_peers, "peer", "peers"),
                ),
                width,
            );
            sections.push(theme.muted(notice));
        }

        let mut total_cpu = 0u64;
        let mut has_cpu = false;
        let mut total_memory = 0u64;
        let mut has_memory = false;
        let mut total_storage = 0u64;
        let mut has_storage = false;
        let mut total_stored = 0u64;
        for report in &sorted {
            if let Some(v) = report.contribution.cpu_millicores {
                total_cpu = total_cpu.saturating_add(v);
                has_cpu = true;
            }
            if let Some(v) = report.contribution.memory_bytes {
                total_memory = total_memory.saturating_add(v);
                has_memory = true;
            }
            if let Some(v) = report.contribution.disk_bytes {
                total_storage = total_storage.saturating_add(v);
                has_storage = true;
            }
            total_stored = total_stored.saturating_add(report.usage.stored_bytes);
        }

        let summary = format!(
            "{} ({}) · Total: {} · {} memory · {} storage · {} stored",
            count(total_peers, "peer", "peers"),
            count(fleets.len(), "fleet", "fleets"),
            if has_cpu {
                format_cpu_millicores(total_cpu)
            } else {
                "unknown CPU".into()
            },
            if has_memory {
                format_bytes(total_memory)
            } else {
                "unknown".into()
            },
            if has_storage {
                format_bytes(total_storage)
            } else {
                "unknown".into()
            },
            format_bytes(total_stored),
        );
        sections.push(wrap_prose(&summary, width));
        let own = sorted
            .iter()
            .find(|report| report.peer_id == view.connected_peer);
        if let Some(total) = own.and_then(|report| report.total_step) {
            sections.push(format!(
                "This peer’s estimate of one copy of everything: {}",
                format_bytes(owc_ranking::total_bytes(total))
            ));
        }
    }

    let (sync_plain, sync_styled) = if caught_up {
        let detail = view
            .last_board_match
            .map(|at| format!(" (matched {})", format_relative_age(at, now)))
            .unwrap_or_default();
        let text = format!("Caught up with a neighbour{detail}");
        let styled = theme.ok(&text);
        (text, styled)
    } else if view.neighbours {
        let detail = view
            .last_board_match
            .map(|at| format!(" (last matched {})", format_relative_age(at, now)))
            .unwrap_or_else(|| " (not yet matched)".into());
        let text = format!("Catching up with neighbours{detail}");
        let styled = theme.warn(&text);
        (text, styled)
    } else {
        let text = "No neighbours yet".to_owned();
        let styled = theme.muted(&text);
        (text, styled)
    };

    if sorted.iter().any(|report| report.connection.is_none()) {
        let note = format!("Connection —: {NOT_KNOWN_YET}");
        sections.push(theme.muted(note));
    }

    let mut legend_plain = Vec::new();
    let mut legend_styled = Vec::new();
    if has_this_peer {
        legend_plain.push("* this peer");
        legend_styled.push(theme.muted("* this peer"));
    }
    if has_other_own_fleet {
        legend_plain.push("+ your fleet");
        legend_styled.push(theme.muted("+ your fleet"));
    }
    let footer_line = if legend_plain.is_empty() {
        sync_styled
    } else {
        let combined_len =
            sync_plain.chars().count() + 3 + legend_plain.join(" · ").chars().count();
        if combined_len <= width {
            format!("{sync_styled} · {}", legend_styled.join(" · "))
        } else {
            format!("{sync_styled}\n{}", legend_styled.join(" · "))
        }
    };
    sections.push(footer_line);

    sections.join("\n\n")
}

fn complete_line(info: &StatusInfo, theme: &Theme) -> String {
    if let Some(lock) = info.effective_lock() {
        return format!("{} ({})", theme.warn("no"), lock.refusal());
    }
    match &info.browser {
        Some(check) => match (&check.page, &check.browser, &check.problem) {
            (Some(page), browser, warning) => {
                let sandbox = if check.allow_no_sandbox {
                    "; without-sandbox fallback allowed"
                } else {
                    ""
                };
                format!(
                    "{} ({} rendered {page}{sandbox}){}",
                    theme.ok("yes"),
                    browser.as_deref().unwrap_or("the browser"),
                    warning
                        .as_ref()
                        .map_or_else(String::new, |warning| format!(" · {warning}"))
                )
            }
            _ => format!("{} (checking browser {})", theme.warn("no"), check.version),
        },
        None => theme.muted("unknown"),
    }
}

pub(crate) fn network_label(name: Option<&str>) -> &str {
    name.unwrap_or("Unnamed network")
}

pub(crate) fn network_heading(name: Option<&str>, id: &str) -> String {
    format!("{} · {}", network_label(name), short_id(id))
}

fn version_line(peer_version: Option<&str>) -> String {
    let cli = env!("CARGO_PKG_VERSION");
    match peer_version {
        Some(peer) if peer != cli => format!("{peer} (CLI {cli})"),
        Some(peer) => peer.to_owned(),
        None => cli.to_owned(),
    }
}

fn uptime_line(uptime: Option<Uptime>) -> String {
    let Some(uptime) = uptime else {
        return "not known yet".into();
    };
    let percent =
        |time: TimeOn| time.on_seconds * 100 / (time.on_seconds + time.off_seconds).max(1);
    let since = chrono::DateTime::from_timestamp(uptime.since_seconds as i64, 0)
        .unwrap_or_default()
        .date_naive();
    format!(
        "{}% over 7 days, {}% over 30 days, recorded since {since}",
        percent(uptime.last_7_days),
        percent(uptime.last_30_days),
    )
}

fn uptime_json(uptime: Uptime) -> Value {
    let time = |time: TimeOn| {
        json!({
            "share": time.share(),
            "onSeconds": time.on_seconds,
            "offSeconds": time.off_seconds,
        })
    };
    json!({
        "sinceSeconds": uptime.since_seconds,
        "last7Days": time(uptime.last_7_days),
        "last30Days": time(uptime.last_30_days),
    })
}

fn describe_status(
    info: &StatusInfo,
    update: Option<&owc_update::ReleaseInfo>,
    full: bool,
    theme: &Theme,
) -> String {
    let heading = if info.is_solo() {
        theme.heading(format!("Solo mode · {}", short_id(&info.peer_id)))
    } else {
        theme.heading(format!(
            "{} · {} on the board",
            network_heading(info.name.as_deref(), &info.network_id),
            count(info.board_peers as usize, "peer", "peers"),
        ))
    };

    let fetching = match info.fetch_memory {
        Some(memory) => {
            let state = if memory.enough {
                theme.ok("enough memory")
            } else {
                theme.warn("waiting for memory")
            };
            format!(
                "{state} ({} MiB needed, {} MiB offered)",
                memory.needed_bytes >> 20,
                memory.available_bytes >> 20
            )
        }
        None => theme.muted("memory unknown"),
    };
    let removed_self = info
        .effective_lock()
        .is_some_and(|lock| lock.reason == owc_control::LockReason::RemovedFromNetwork);
    let mut peer_lines = vec![
        theme.heading("Peer"),
        format!(
            "  Status:        {}",
            if removed_self {
                theme.warn("removed from the network")
            } else {
                theme.ok("running")
            }
        ),
        format!(
            "  Version:       {}",
            version_line(info.software_version.as_deref())
        ),
    ];
    if let Some(latest) = update {
        peer_lines.push(format!(
            "  Update:        {} (run `owc update`)",
            theme.warn(format!("{} available", latest.version))
        ));
    }
    peer_lines.extend([
        format!("  Network:       {}", display_id(&info.network_id, full)),
        format!("  Fleet:         {}", display_id(&info.fleet_id, full)),
        format!("  Peer:          {}", display_id(&info.peer_id, full)),
        format!("  Complete:      {}", complete_line(info, theme)),
        format!("  Fetching:      {}", fetching),
        format!("  Active crawls: {}", info.active_crawls),
    ]);
    if !info.is_solo() {
        peer_lines.push(format!("  Uptime:        {}", uptime_line(info.uptime)));
    }
    for (site, file) in &info.damaged_files {
        peer_lines.push(theme.warn(if site.is_empty() {
            format!("  Damaged file: {file}")
        } else {
            format!("  Damaged file for {site}: {file}")
        }));
    }
    if info.chunks.found > 0 {
        peer_lines.push(format!(
            "  Damage:        {}",
            owc::format::chunks_line(info.chunks)
        ));
    }
    let peer_section = peer_lines.join("\n");

    let mut contribution_lines = vec![
        theme.heading("Contribution"),
        format!(
            "  CPU:           {}",
            format_cpu(info.contribution.cpu_millicores)
        ),
        format!(
            "  Memory:        {}",
            format_bytes_opt(info.contribution.memory_bytes)
        ),
        format!(
            "  Storage:       {}",
            format_bytes_opt(info.contribution.disk_bytes)
        ),
    ];
    if info.disk_full {
        contribution_lines.push(format!(
            "  Disk:          {}",
            theme.warn("full (new pages are not stored until there is space)")
        ));
    }
    if let Some(country) = info.contribution.ip_country.as_deref() {
        contribution_lines.push(format!("  IP country:    {country}"));
    }
    let contribution_section = contribution_lines.join("\n");

    let removed: HashSet<&str> = info.removed.iter().map(String::as_str).collect();
    let mut own_fleet_peers = Vec::new();
    let mut other_fleet_peers = Vec::new();
    let mut other_fleets = HashSet::new();
    for (id, fleet) in &info.fleet_ids {
        if fleet == &info.fleet_id {
            own_fleet_peers.push(id.as_str());
        } else {
            other_fleet_peers.push((id.as_str(), fleet.as_str()));
            other_fleets.insert(fleet.as_str());
        }
    }
    let removed_known = info
        .fleet_ids
        .keys()
        .filter(|id| removed.contains(id.as_str()))
        .count();

    let mut known_parts = vec![format!("{} in your fleet", own_fleet_peers.len())];
    if !other_fleet_peers.is_empty() {
        known_parts.push(format!(
            "{} in {}",
            other_fleet_peers.len(),
            count(other_fleets.len(), "other fleet", "other fleets")
        ));
    }
    if removed_known > 0 {
        known_parts.push(format!("{removed_known} removed"));
    }

    let mut peers_lines = vec![
        theme.heading("Peers"),
        format!(
            "  Known:         {} ({})",
            count(info.fleet_ids.len(), "peer", "peers"),
            known_parts.join(", ")
        ),
    ];

    if full {
        if !info.fleet_ids.is_empty() {
            peers_lines.push(format!("  Known peers ({}):", info.fleet_ids.len()));
            for (id, fleet) in &info.fleet_ids {
                let mut tags = Vec::new();
                if id == &info.peer_id {
                    tags.push("(this peer)");
                } else if fleet == &info.fleet_id {
                    tags.push("(your fleet)");
                }
                if removed.contains(id.as_str()) {
                    tags.push("(removed)");
                }
                let suffix = if tags.is_empty() {
                    String::new()
                } else {
                    format!("  {}", tags.join(" "))
                };
                peers_lines.push(format!("    {id}  fleet {fleet}{suffix}"));
            }
        }
    } else if own_fleet_peers.len() > 1 || own_fleet_peers.iter().any(|id| removed.contains(*id)) {
        peers_lines.push(format!("  Your fleet ({}):", own_fleet_peers.len()));
        for id in own_fleet_peers.iter().take(COMPACT_PEER_LIMIT) {
            let mut tags = Vec::new();
            if *id == info.peer_id {
                tags.push("(this peer)");
            }
            if removed.contains(*id) {
                tags.push("(removed)");
            }
            let suffix = if tags.is_empty() {
                String::new()
            } else {
                format!("  {}", tags.join(" "))
            };
            peers_lines.push(format!("    {}{suffix}", short_id(id)));
        }
        if own_fleet_peers.len() > COMPACT_PEER_LIMIT {
            peers_lines.push(theme.muted(format!(
                "    … and {} more in your fleet (use --full to list all)",
                own_fleet_peers.len() - COMPACT_PEER_LIMIT
            )));
        }
    }

    if info.neighbours.is_empty() {
        peers_lines.push(format!(
            "  Neighbours: {}",
            theme.muted(if removed_self {
                "none (removed from the network)"
            } else {
                "no neighbours yet (looking for other peers)"
            })
        ));
        if let Some(waiting) = info.waiting() {
            peers_lines.push(format!("  {waiting} Paste it with `owc join`."));
        }
    } else {
        peers_lines.push(format!("  Neighbours ({}):", info.neighbours.len()));
        let limit = if full {
            info.neighbours.len()
        } else {
            COMPACT_PEER_LIMIT
        };
        for (id, contribution) in info.neighbours.iter().take(limit) {
            let fleet_tag = if info
                .fleet_ids
                .get(id)
                .is_some_and(|fleet| fleet == &info.fleet_id)
            {
                "(your fleet) "
            } else {
                "(other fleet)"
            };
            let summary = contribution.as_ref().map_or_else(
                || theme.muted("no peer report yet"),
                format_contribution_inline,
            );
            let connection = info
                .connections
                .get(id)
                .map_or(NOT_KNOWN_YET, |connection| connection.as_str());
            peers_lines.push(format!(
                "    {}  {fleet_tag}  {connection:13}  {summary}",
                display_id(id, full)
            ));
        }
        if !full && info.neighbours.len() > COMPACT_PEER_LIMIT {
            peers_lines.push(theme.muted(format!(
                "    … and {} more neighbours (use --full to list all)",
                info.neighbours.len() - COMPACT_PEER_LIMIT
            )));
        }
    }

    let mut sections = if info.is_solo() {
        vec![
            heading,
            peer_section,
            contribution_section,
            theme.muted(
                "Solo mode: networking is disabled. Start a network with `owc network create --name <name>` or join one with `owc join`.",
            ),
        ]
    } else {
        let peers_section = peers_lines.join("\n");
        let mut sections = vec![heading, peer_section, contribution_section, peers_section];
        if !full && (!other_fleet_peers.is_empty() || info.fleet_ids.len() > COMPACT_PEER_LIMIT) {
            sections.push(
                theme.muted(
                    "Use `owc status --full` for full 64-character IDs and every known peer.",
                ),
            );
        }
        sections
    };
    if let Some(import) = &info.moving {
        let line = if let Some(error) = &import.error {
            theme.warn(format!(
                "Moving captures paused ({}/{} captures, {} left): {error}",
                import.imported,
                import.total,
                format_bytes(import.bytes_remaining)
            ))
        } else {
            theme.muted(format!(
                "Moving captures: {}/{} captures ({} left)",
                import.imported,
                import.total,
                format_bytes(import.bytes_remaining)
            ))
        };
        sections.push(line);
    }
    sections.join("\n\n")
}

struct OfflinePeer<'a> {
    name: Option<&'a str>,
    network: &'a str,
    fleet: &'a str,
    peer: &'a str,
    state: &'a str,
    newer: bool,
    solo: bool,
    data: Option<&'a Path>,
}

fn describe_offline(
    offline: &OfflinePeer<'_>,
    update: Option<&owc_update::ReleaseInfo>,
    full: bool,
    theme: &Theme,
) -> String {
    let heading = if offline.solo {
        theme.heading(format!("Solo mode · {}", short_id(offline.peer)))
    } else {
        theme.heading(network_heading(offline.name, offline.network))
    };
    let mut peer_lines = vec![
        theme.heading("Peer"),
        format!("  Status:   {}", theme.warn(offline.state)),
        format!("  Version:  {}", env!("CARGO_PKG_VERSION")),
    ];
    if let Some(latest) = update {
        peer_lines.push(format!(
            "  Update:   {} (run `owc update`)",
            theme.warn(format!("{} available", latest.version))
        ));
    }
    peer_lines.extend([
        format!("  Network:  {}", display_id(offline.network, full)),
        format!("  Fleet:    {}", display_id(offline.fleet, full)),
        format!("  Peer:     {}", display_id(offline.peer, full)),
    ]);
    let peer_section = peer_lines.join("\n");
    let footer = match offline.state {
        "stopped" => format!("Start it with `{}`.", start_command_hint(offline.data)),
        "incompatible" if offline.newer => {
            "The running peer is newer than this owc. Update owc.".to_owned()
        }
        "incompatible" => {
            "The running peer is older than this owc. Run `owc peer stop`, then `owc peer start`."
                .to_owned()
        }
        _ => "The peer’s control socket is unresponsive.".to_owned(),
    };
    format!("{heading}\n\n{peer_section}\n\n{footer}")
}

pub enum StatusOutput {
    Running(String),
    Offline(String),
}

pub async fn status(
    folder: &Path,
    data: Option<&Path>,
    json: bool,
    full: bool,
    stdout_theme: &Theme,
    stderr_theme: &Theme,
) -> Result<StatusOutput, String> {
    let mut result = json!({
        "version": 1,
        "controlProtocol": owc_control::PROTOCOL_VERSION,
        "softwareVersion": env!("CARGO_PKG_VERSION"),
        "peer": null,
    });
    if json && !folder.try_exists().map_err(|e| e.to_string())? {
        result["recommended"] = json!(owc::Limits::recommended(folder));
        return Ok(StatusOutput::Running(result.to_string()));
    }
    let (saved, _) = Membership::load(folder)?;
    let peer = saved.peer.to_string();
    let network = saved.network.id();
    let mut newer = false;
    let (state, status) = match probe_status(folder, PROBE_TIMEOUT).await {
        Ok(info)
            if info.peer_id == peer
                && info.network_id == network
                && info.fleet_id == saved.fleet_id.to_string() =>
        {
            ("running", Some(info))
        }
        Err(ProbeError::NotRunning) => ("stopped", None),
        Err(ProbeError::Failed(owc_control::ClientError::Incompatible(version))) => {
            newer = version > owc_control::PROTOCOL_VERSION;
            ("incompatible", None)
        }
        Err(ProbeError::Failed(owc_control::ClientError::Io(e)))
            if e.kind() == io::ErrorKind::PermissionDenied =>
        {
            return Err(e.to_string());
        }
        _ => ("unresponsive", None),
    };
    if !json {
        let cached = if owc_update::updates_disabled() {
            None
        } else {
            folder.parent().and_then(|data_dir| {
                owc_update::cached_update(
                    data_dir,
                    env!("CARGO_PKG_VERSION"),
                    owc_update::now_unix_secs(),
                )
            })
        };
        if let Some(info) = status {
            return Ok(StatusOutput::Running(describe_status(
                &info,
                cached.as_ref(),
                full,
                stdout_theme,
            )));
        }
        let fleet = saved.fleet_id.to_string();
        return Ok(StatusOutput::Offline(describe_offline(
            &OfflinePeer {
                name: saved.network.name.as_deref(),
                network: &network,
                fleet: &fleet,
                peer: &peer,
                state,
                newer,
                solo: saved.solo,
                data,
            },
            cached.as_ref(),
            full,
            stderr_theme,
        )));
    }
    let moving = status
        .as_ref()
        .and_then(|s| s.moving.clone())
        .or_else(|| folder.parent().and_then(owc::moving::disk_status));
    result["peer"] = json!({
        "networkId": network, "name": saved.network.name, "peerId": peer, "state": state,
        "solo": saved.solo,
        "moving": moving,
        "softwareVersion": status.as_ref().and_then(|s| s.software_version.as_deref()),
        "fleetId": saved.fleet_id.to_string(),
        "fleetIds": status.as_ref().map(|s| &s.fleet_ids),
        "removed": status.as_ref().map(|s| &s.removed),
        "activeCrawls": status.as_ref().map(|s| s.active_crawls),
        "damagedFiles": status.as_ref().map(|s| &s.damaged_files),
        "chunks": status.as_ref().map(|s| s.chunks),
        "complete": status.as_ref().map(StatusInfo::is_complete),
        "lock": status.as_ref().and_then(StatusInfo::effective_lock),
        "browser": status.as_ref().and_then(|s| s.browser.as_ref()),
        "fetchMemory": status.as_ref().and_then(|s| s.fetch_memory),
        "sql": status.as_ref().and_then(|s| s.sql.as_ref()),
        "contribution": status.as_ref().map(|s| &s.contribution),
        "diskFull": status.as_ref().map(|s| s.disk_full),
        "neighbourCount": status.as_ref().map(|s| s.neighbours.len()),
        "boardPeers": status.as_ref().map(|s| s.board_peers),
        "contacts": status.as_ref().and_then(|s| s.contacts),
        "neighbours": status.as_ref().map(|s| &s.neighbours),
        "connections": status.as_ref().map(|s| &s.connections),
        "uptime": status.as_ref().and_then(|s| s.uptime).map(uptime_json),
    });
    Ok(StatusOutput::Running(result.to_string()))
}

const FIRST: [&str; 11] = [
    "crawl",
    "address",
    "site",
    "pattern",
    "peer",
    "capture_id",
    "status",
    "outcome",
    "ending",
    "problem",
    "error",
];

const SHOWN: [&str; 4] = ["timestamp", "level", "message", "target"];

pub fn logs(logs: RecentLogs, json: bool) -> Result<String, String> {
    let mut entries = Vec::with_capacity(logs.entries.len());
    for entry in logs.entries {
        let fields: Map<String, Value> = serde_json::from_str(&entry.line)
            .map_err(|error| format!("peer sent an unreadable log entry: {error}"))?;
        entries.push((entry.id, fields));
    }
    if json {
        let entries: Vec<Value> = entries
            .into_iter()
            .map(|(id, fields)| json!({"id": id, "fields": fields}))
            .collect();
        return Ok(json!({"version": 1, "peerId": logs.peer_id, "entries": entries}).to_string());
    }
    Ok(entries
        .iter()
        .rev()
        .map(|(_, fields)| readable(fields))
        .collect::<Vec<_>>()
        .join("\n"))
}

fn readable(fields: &Map<String, Value>) -> String {
    let text = |key| fields.get(key).and_then(Value::as_str).unwrap_or_default();
    let time: String = text("timestamp")
        .replacen('T', " ", 1)
        .chars()
        .take(23)
        .collect();
    let mut line = format!("{time}  {:<5}  {}", text("level"), text("message"));
    let rest = fields
        .keys()
        .map(String::as_str)
        .filter(|key| !FIRST.contains(key) && !SHOWN.contains(key));
    for key in FIRST.into_iter().chain(rest) {
        match fields.get(key) {
            Some(Value::String(said))
                if !said.is_empty() && !said.chars().any(|c| c.is_whitespace() || c == '"') =>
            {
                line.push_str(&format!(" {key}={said}"));
            }
            Some(other) => line.push_str(&format!(" {key}={other}")),
            None => {}
        }
    }
    line.trim_end().to_owned()
}

pub async fn crawls(client: owc_control::Client, json: bool) -> Result<String, String> {
    let entries = client.list_crawls().await.map_err(|e| e.to_string())?;
    Ok(if json {
        json!(entries).to_string()
    } else {
        entries
            .into_iter()
            .map(|entry| format!("{}/{}  {}", entry.site, entry.name, entry.text))
            .collect::<Vec<_>>()
            .join("\n")
    })
}

fn sanitise_terminal(text: &str, preserve_newlines: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    for next in chars.by_ref() {
                        if ('@'..='~').contains(&next) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    while let Some(next) = chars.next() {
                        if next == '\x07' {
                            break;
                        }
                        if next == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                Some(_) => {
                    chars.next();
                }
                None => {}
            }
            continue;
        }
        if ch == '\n' {
            if preserve_newlines {
                out.push('\n');
            } else {
                out.push(' ');
            }
        } else if ch == '\t' {
            out.push(' ');
        } else if !ch.is_control() {
            out.push(ch);
        }
    }
    out
}

pub fn views_list(views: &[ViewInfo], json_output: bool, theme: &Theme) -> String {
    if json_output {
        return json!(views).to_string();
    }
    if views.is_empty() {
        return "No views saved yet.".to_owned();
    }
    let now = now_secs();
    let mut table = Table::new();
    table
        .load_style(presets::NOTHING)
        .set_content_arrangement(ContentArrangement::Disabled);
    table.set_header(["View", "Columns", "Summary", "Updated"]);
    for view in views {
        let name = format!("views.{}", sanitise_terminal(&view.name, false));
        let columns = if view.error.is_some() && view.columns.is_empty() {
            "—".to_owned()
        } else {
            view.columns.len().to_string()
        };
        let summary = if let Some(error) = view.error.as_deref() {
            let line = sanitise_terminal(error.lines().next().unwrap_or(error), false);
            format!("broken: {}", line.trim())
        } else {
            let first = view
                .description
                .lines()
                .map(|line| sanitise_terminal(line, false))
                .map(|line| line.trim().to_owned())
                .find(|line| !line.is_empty());
            first.unwrap_or_else(|| "—".to_owned())
        };
        let updated = if view.updated_at == 0 {
            "—".to_owned()
        } else {
            format_relative_age(view.updated_at / 1000, now)
        };
        table.add_row([name, columns, summary, updated]);
    }
    for (index, column) in table.column_iter_mut().enumerate() {
        let right = if index == 3 { 0 } else { 2 };
        column.set_padding((0, right));
        if matches!(index, 1 | 3) {
            column.set_cell_alignment(CellAlignment::Right);
        }
    }
    let mut lines: Vec<String> = table
        .to_string()
        .lines()
        .map(|line| line.trim_end().to_owned())
        .collect();
    if let Some(header) = lines.first_mut() {
        *header = theme.heading(header.as_str());
    }
    lines.join("\n")
}

pub fn view_detail(view: &ViewInfo, json_output: bool, theme: &Theme) -> String {
    if json_output {
        return json!(view).to_string();
    }
    let mut sections =
        vec![theme.heading(format!("views.{}", sanitise_terminal(&view.name, false)))];
    if let Some(error) = view.error.as_deref() {
        sections.push(theme.err(format!("Broken: {}", sanitise_terminal(error, false))));
    }
    let clean_description = sanitise_terminal(view.description.trim(), true);
    if !clean_description.trim().is_empty() {
        sections.push(clean_description);
    }
    if !view.columns.is_empty() {
        let mut table = Table::new();
        table
            .load_style(presets::NOTHING)
            .set_content_arrangement(ContentArrangement::Disabled);
        table.set_header(["Column", "Type", "Description"]);
        for column in &view.columns {
            table.add_row([
                sanitise_terminal(&column.name, false),
                sanitise_terminal(&column.data_type, false),
                column
                    .description
                    .as_deref()
                    .map(|d| sanitise_terminal(d, false))
                    .unwrap_or_else(|| "—".to_owned()),
            ]);
        }
        for (index, column) in table.column_iter_mut().enumerate() {
            let right = if index == 2 { 0 } else { 2 };
            column.set_padding((0, right));
        }
        let mut lines: Vec<String> = table
            .to_string()
            .lines()
            .map(|line| line.trim_end().to_owned())
            .collect();
        if let Some(header) = lines.first_mut() {
            *header = theme.heading(header.as_str());
        }
        sections.push(lines.join("\n"));
    }
    let mut relations = Vec::new();
    if !view.uses.is_empty() {
        let uses: Vec<String> = view
            .uses
            .iter()
            .map(|name| format!("views.{}", sanitise_terminal(name, false)))
            .collect();
        relations.push(format!("Uses: {}", uses.join(", ")));
    }
    if !view.used_by.is_empty() {
        let used_by: Vec<String> = view
            .used_by
            .iter()
            .map(|name| format!("views.{}", sanitise_terminal(name, false)))
            .collect();
        relations.push(format!("Used by: {}", used_by.join(", ")));
    }
    if !relations.is_empty() {
        sections.push(relations.join("\n"));
    }
    sections.push(format!(
        "{}\n{}",
        theme.heading("SQL"),
        sanitise_terminal(view.sql.trim_end(), true)
    ));
    sections.join("\n\n")
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use owc_control::reports::{Connection, NetworkView, PeerReport, Usage};
    use owc_control::{BrowserCheck, Contribution, StatusInfo};

    use super::{OfflinePeer, Theme, describe_offline, describe_status, render_board};

    fn hex_id(seed: usize) -> String {
        format!("{seed:012x}{}", "a".repeat(52))
    }

    fn sample_contribution(cpu: u64, mem: u64, disk: u64) -> Contribution {
        Contribution {
            cpu_millicores: Some(cpu),
            memory_bytes: Some(mem),
            disk_bytes: Some(disk),
            inbound_bytes_per_second: None,
            outbound_bytes_per_second: None,
            ip_country: Some("FI".into()),
        }
    }

    fn sample_status(
        peer_count: usize,
        own_fleet_extra: usize,
        neighbour_count: usize,
    ) -> StatusInfo {
        let network_id = hex_id(1);
        let fleet_id = hex_id(2);
        let peer_id = hex_id(3);
        let mut fleet_ids = BTreeMap::new();
        fleet_ids.insert(peer_id.clone(), fleet_id.clone());
        let mut neighbours = BTreeMap::new();
        let mut connections = BTreeMap::new();
        for i in 1..peer_count {
            let id = hex_id(100 + i);
            let fleet = if i <= own_fleet_extra {
                fleet_id.clone()
            } else {
                hex_id(10_000 + i)
            };
            fleet_ids.insert(id.clone(), fleet);
            if i <= neighbour_count {
                neighbours.insert(
                    id,
                    Some(sample_contribution(
                        if i % 2 == 0 { 500 } else { 4000 },
                        512 << 20,
                        100 << 30,
                    )),
                );
                if i != 2 {
                    let relayed = i % 3 == 0;
                    connections.insert(hex_id(100 + i), Connection::ALL[usize::from(relayed) * 2]);
                }
            }
        }
        StatusInfo {
            peer_id,
            protocol_version: owc_control::PROTOCOL_VERSION,
            active_crawls: 0,
            pid: Some(42),
            network_id,
            name: Some("Nordic news".into()),
            contribution: sample_contribution(2000, 3_543_348_019, 100 << 30),
            neighbours,
            sql: None,
            fleet_id,
            fleet_ids,
            removed: Vec::new(),
            board_peers: peer_count as u32,
            contacts: None,
            chunks: Default::default(),
            software_version: Some(env!("CARGO_PKG_VERSION").into()),
            fetch_memory: None,
            browser: Some(BrowserCheck {
                version: "145.0".into(),
                page: Some("https://www.wikipedia.org/".into()),
                browser: Some("chrome-headless-shell".into()),
                problem: None,
                checked_at: Some(1_800_000_000),
                sandbox_blocked: false,
                allow_no_sandbox: false,
                clock_problem: None,
                clock_difference: None,
                lock: None,
            }),
            solo: Some(false),
            moving: None,
            damaged_files: vec![],
            connections,
            uptime: None,
            lock: None,
            can_rename: false,
            disk_full: false,
        }
    }

    fn sample_board(count: usize, own_fleet_extra: usize) -> NetworkView {
        let own_peer = hex_id(3);
        let own_fleet = hex_id(2);
        let now = 1_800_000_000;
        let specs = [
            (2000, 3_543_348_019, 100 << 30, 0, true),
            (500, 512 << 20, 50 << 30, 12 << 20, true),
            (16_000, 16 << 30, 1_319_413_953_331, 512 << 20, true),
            (1000, 2 << 30, 20 << 30, 0, false),
        ];
        let mut reports = Vec::with_capacity(count);
        for i in 0..count {
            let (cpu, mem, disk, stored, renders) = specs[i % specs.len()];
            let peer_id = if i == 0 {
                own_peer.clone()
            } else {
                hex_id(100 + i)
            };
            let fleet_id = if i <= own_fleet_extra {
                own_fleet.clone()
            } else {
                hex_id(10_000 + i)
            };
            reports.push(PeerReport {
                peer_id,
                fleet_id,
                published: now - (i as u64 * 60),
                contribution: sample_contribution(cpu, mem, disk),
                usage: Usage {
                    cpu: None,
                    memory: None,
                    stored_bytes: stored,
                },
                software_version: Some("0.1.19".into()),
                renders_pages: renders,
                lock_reason: None,
                holds_archive: [Some(true), Some(true), Some(false), None][i % 4],
                holds_index: [Some(true), Some(false), Some(true), None][i % 4],
                not_ready: if i == 0 {
                    vec!["Archive".into(), "Index".into()]
                } else {
                    vec![]
                },
                connection: Connection::ALL.get(i % 4).copied(),
                reliability_step: [Some(3), Some(0), Some(1), None][i % 4],
                total_step: [Some(262), None][i % 2],
                data_centre: (i == 3).then_some(true),
                displaced: [Some(true), Some(false), None, None][i % 4],
                slow_disk: Some(false),
            });
        }
        NetworkView {
            connected_peer: own_peer,
            neighbours: count > 1,
            catching_up: false,
            reports,
            last_board_match: (count > 1).then_some(now - 12),
        }
    }

    #[test]
    fn status_shows_rendering_clock_and_fetch_memory_separately() {
        let mut info = sample_status(1, 0, 0);
        info.fetch_memory = Some(owc_control::FetchMemory {
            needed_bytes: 768 << 20,
            available_bytes: 512 << 20,
            enough: false,
        });
        let lock = owc_control::PeerLock::wrong_clock(Some(
            "This computer's clock is 26 hours ahead.".into(),
        ));
        let problem = lock.refusal();
        info.browser.as_mut().unwrap().clock_problem = Some(problem.clone());
        info.browser.as_mut().unwrap().lock = Some(lock.clone());
        info.lock = Some(lock);
        let text = describe_status(&info, None, false, &Theme::plain());
        for message in [
            "Complete:      no",
            problem.as_str(),
            "waiting for memory (768 MiB needed, 512 MiB offered)",
        ] {
            assert_eq!(text.matches(message).count(), 1, "{text}");
        }
        info.browser.as_mut().unwrap().clock_problem = None;
        info.browser.as_mut().unwrap().lock = None;
        info.lock = None;
        let text = describe_status(&info, None, false, &Theme::plain());
        assert!(text.contains("Complete:      yes"));
        assert!(text.contains("chrome-headless-shell rendered https://www.wikipedia.org/"));
        assert!(text.contains("waiting for memory"));
        assert!(!text.contains("Disk:"));
        info.disk_full = true;
        let text = describe_status(&info, None, false, &Theme::plain());
        assert!(text.contains("Disk:          full (new pages are not stored"));
    }

    #[test]
    fn status_shows_uptime_in_one_line_and_never_rounds_it_up() {
        let mut info = sample_status(1, 0, 0);
        let line = |info: &StatusInfo| {
            let text = describe_status(info, None, false, &Theme::plain());
            let lines: Vec<_> = text.lines().filter(|l| l.contains("Uptime:")).collect();
            assert!(lines.len() < 2, "{text}");
            lines.first().map(|line| line.trim().to_owned())
        };
        assert_eq!(line(&info).unwrap(), "Uptime:        not known yet");
        let time = |on_seconds, off_seconds| owc_control::TimeOn {
            on_seconds,
            off_seconds,
        };
        let mut uptime = owc_control::Uptime {
            since_seconds: 1_800_000_000,
            last_7_days: time(604_799, 1),
            last_30_days: time(3, 1),
        };
        info.uptime = Some(uptime);
        let shown = "Uptime:        99% over 7 days, 75% over 30 days, recorded since 2027-01-15";
        assert_eq!(line(&info).unwrap(), shown);
        assert_eq!(super::uptime_json(uptime)["last30Days"]["share"], 0.75);
        uptime.last_30_days = time(29, 71);
        info.uptime = Some(uptime);
        assert!(line(&info).unwrap().contains(", 29% over 30 days"));
        info.solo = Some(true);
        assert_eq!(line(&info), None);
    }

    #[test]
    fn status_scales_cleanly_across_1_2_4_and_120_peers_without_raw_json() {
        let plain = Theme::plain();

        let one = describe_status(&sample_status(1, 0, 0), None, false, &plain);
        assert!(!one.contains('{'), "{one}");
        assert!(one.contains(env!("CARGO_PKG_VERSION")), "{one}");
        assert!(one.contains("2 cores"), "{one}");
        assert!(one.contains("3.3 GiB"), "{one}");
        assert!(one.contains("no neighbours yet"), "{one}");
        assert!(!one.contains(&hex_id(3)), "{one}");
        assert!(one.contains(&hex_id(3)[..12]), "{one}");

        let mut older_peer = sample_status(1, 0, 0);
        older_peer.software_version = Some("0.0.1".into());
        let with_update = describe_status(
            &older_peer,
            Some(&owc_update::ReleaseInfo {
                version: "9.9.9".into(),
                url: "https://example.com/tag/v9.9.9".into(),
            }),
            false,
            &plain,
        );
        assert!(
            with_update.contains(&format!("0.0.1 (CLI {})", env!("CARGO_PKG_VERSION"))),
            "{with_update}"
        );
        assert!(with_update.contains("9.9.9 available"), "{with_update}");

        let two = describe_status(&sample_status(2, 1, 1), None, false, &plain);
        assert!(two.contains("Your fleet (2):"), "{two}");
        assert!(two.contains("(your fleet)"), "{two}");
        assert!(
            two.contains("4 cores · 512 MiB memory · 100 GiB storage"),
            "{two}"
        );

        let four = describe_status(&sample_status(4, 1, 3), None, false, &plain);
        assert!(four.contains("(your fleet)"), "{four}");
        assert!(four.contains("(other fleet)"), "{four}");
        assert!(four.contains("0.5 cores"), "{four}");
        for (id, connection) in [(101, "direct"), (102, "not known yet"), (103, "relayed")] {
            let id = &hex_id(id)[..12];
            let line = four
                .lines()
                .find(|l| l.contains(id) && l.contains("fleet)  "));
            assert!(line.unwrap().contains(connection), "{four}");
        }

        let many_info = sample_status(120, 1, 3);
        let many_compact = describe_status(&many_info, None, false, &plain);
        assert!(many_compact.contains("120 peers"), "{many_compact}");
        assert!(many_compact.lines().count() < 35, "{many_compact}");
        assert!(many_compact.contains("--full"), "{many_compact}");

        let many_full = describe_status(&many_info, None, true, &plain);
        assert!(many_full.contains(&hex_id(100 + 119)), "{many_full}");
        assert!(many_full.contains("Known peers (120):"), "{many_full}");
        assert!(!many_full.contains('{'), "{many_full}");

        let offline = describe_offline(
            &OfflinePeer {
                name: Some("Nordic news"),
                network: &hex_id(1),
                fleet: &hex_id(2),
                peer: &hex_id(3),
                state: "stopped",
                newer: false,
                solo: false,
                data: None,
            },
            None,
            false,
            &plain,
        );
        assert!(offline.contains("Status:   stopped"), "{offline}");
        assert!(offline.contains(env!("CARGO_PKG_VERSION")), "{offline}");
        assert!(offline.contains("owc peer start"), "{offline}");
    }

    #[test]
    fn board_aligns_mixed_units_within_80_columns_and_scales_to_120_peers() {
        let plain = Theme::plain();
        let now = 1_800_000_000;

        let one = render_board(&sample_board(1, 0), false, false, true, 80, now, &plain);
        assert!(one.contains("* this peer"), "{one}");
        assert!(one.contains("No neighbours yet"), "{one}");
        assert!(one.contains("1 peer (1 fleet)"), "{one}");

        let two = render_board(&sample_board(2, 1), false, false, true, 80, now, &plain);
        assert!(two.contains("* this peer"), "{two}");
        assert!(two.contains("+ your fleet"), "{two}");
        assert!(
            two.contains("Caught up with a neighbour (matched 12s ago)"),
            "{two}"
        );

        let four = render_board(&sample_board(4, 1), false, false, true, 80, now, &plain);
        assert!(four.contains("Holds"), "{four}");
        assert!(
            four.contains("Connection ") && !four.contains(" Link "),
            "{four}"
        );
        assert!(four.contains("Not ready for Archive, Index"), "{four}");
        for facts in ["AID", "A–", "–I", "??"] {
            assert!(four.contains(&format!(" {facts} ")), "{four}");
        }
        let json = super::board(sample_board(4, 1), None, true, false, false, false, &plain);
        let json: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(
            json["board"][0]["notReady"],
            serde_json::json!(["Archive", "Index"])
        );
        assert_eq!(json["board"][1]["notReady"], serde_json::json!([]));
        assert_eq!(json["board"][1]["holdsArchive"], true);
        assert_eq!(json["board"][1]["holdsIndex"], false);
        assert_eq!(json["board"][0]["displaced"], true);
        assert!(json["board"][3]["holdsIndex"].is_null());
        assert_eq!(json["board"][0]["reliabilityStep"], 3);
        assert_eq!(json["board"][0]["totalStep"], 262);
        assert_eq!(json["board"][0]["totalBytes"], 433_243_677_190u64);
        for field in ["reliabilityStep", "totalStep", "totalBytes"] {
            assert!(json["board"][3][field].is_null());
        }
        assert!(four.contains("Holds On"), "{four}");
        assert!(
            four.contains("This peer’s estimate of one copy of everything: 403.5 GiB"),
            "{four}"
        );
        assert!(four.contains(" CPU "), "{four}");
        assert_eq!(json["board"][3]["dataCentre"], true);
        assert!(json["board"][0]["dataCentre"].is_null());
        assert_eq!(four.matches("# known to be in a data centre").count(), 1);
        assert_eq!(four.matches('#').count(), 2, "{four}");
        assert!(!two.contains('#'), "{two}");
        assert!(four.contains(" 0.5 "), "{four}");
        for connection in ["direct", "mixed", "relayed", "—"] {
            assert!(four.contains(&format!(" {connection} ")), "{four}");
        }
        assert!(four.contains("Connection —: not known yet"), "{four}");
        assert!(!two.contains("not known yet"), "{two}");
        assert!(four.contains("512 MiB"), "{four}");
        assert!(four.contains("1.2 TiB"), "{four}");
        for line in four.lines() {
            assert!(
                line.chars().count() <= 80,
                "board line exceeded 80 columns ({}): {line}",
                line.chars().count()
            );
        }

        let mut marked = sample_board(4, 1);
        for report in &mut marked.reports {
            report.renders_pages = false;
            report.data_centre = Some(true);
            report.slow_disk = Some(true);
            report.contribution.cpu_millicores = Some(19_500);
            report.connection = Some(Connection::Relayed);
        }
        let marked = render_board(&marked, false, false, true, 80, now, &plain);
        assert!(marked.contains(" *!#~ "), "{marked}");
        assert!(marked.contains("~ slow disk"), "{marked}");
        assert!(!four.contains("slow disk"), "{four}");
        for line in marked.lines() {
            assert!(line.chars().count() <= 80, "{marked}");
        }

        let many_view = sample_board(120, 1);
        let tty_capped = render_board(&many_view, false, false, true, 80, now, &plain);
        assert!(
            tty_capped.contains("showing 25 of 120 peers"),
            "{tty_capped}"
        );
        assert!(tty_capped.contains("120 peers"), "{tty_capped}");
        assert!(tty_capped.contains(&hex_id(3)[..12]), "{tty_capped}");
        for line in tty_capped.lines() {
            assert!(
                line.chars().count() <= 80,
                "120-peer board line exceeded 80 columns ({}): {line}",
                line.chars().count()
            );
        }

        let tty_all = render_board(&many_view, false, true, true, 80, now, &plain);
        assert!(!tty_all.contains("showing 25"), "{tty_all}");
        assert!(tty_all.contains(&hex_id(100 + 119)[..12]), "{tty_all}");

        let piped = render_board(&many_view, false, false, false, 80, now, &plain);
        assert!(!piped.contains("showing 25"), "{piped}");
        assert!(piped.contains(&hex_id(100 + 119)[..12]), "{piped}");

        let full = render_board(&many_view, true, false, true, 80, now, &plain);
        assert!(full.contains(&hex_id(100 + 119)), "{full}");
    }

    #[test]
    fn board_shows_lock_reasons_without_mislabelling_wrong_clock_as_cannot_render_pages() {
        use owc_control::LockReason;

        let plain = Theme::plain();
        let now = 1_800_000_000;

        let mut wrong_clock_view = sample_board(2, 0);
        wrong_clock_view.reports[1].renders_pages = false;
        wrong_clock_view.reports[1].lock_reason = Some(LockReason::WrongClock);
        let text = render_board(&wrong_clock_view, false, false, true, 80, now, &plain);
        assert!(
            text.contains(&format!("{}  ! wrong clock", &hex_id(101)[..12])),
            "{text}"
        );
        assert!(
            text.contains("! does not dispatch or fetch (see reason above)"),
            "{text}"
        );
        assert!(!text.contains("cannot render pages"), "{text}");
        for line in text.lines() {
            assert!(
                line.chars().count() <= 80,
                "board line exceeded 80 columns ({}): {line}",
                line.chars().count()
            );
        }
        let json_out = super::board(wrong_clock_view, None, true, false, false, false, &plain);
        let parsed: serde_json::Value = serde_json::from_str(&json_out).unwrap();
        assert_eq!(parsed["board"][0]["rendersPages"], true);
        assert!(parsed["board"][0]["lockReason"].is_null());
        assert_eq!(parsed["board"][1]["rendersPages"], false);
        assert_eq!(parsed["board"][1]["lockReason"], "wrongClock");

        let mut offline_view = sample_board(2, 0);
        offline_view.reports[1].renders_pages = false;
        offline_view.reports[1].lock_reason = Some(LockReason::NoInternet);
        let offline_text = render_board(&offline_view, false, false, true, 80, now, &plain);
        assert!(
            offline_text.contains(&format!("{}  ! no internet", &hex_id(101)[..12])),
            "{offline_text}"
        );
        assert!(
            !offline_text.contains("cannot render pages"),
            "{offline_text}"
        );

        for (lock_reason, expected_reason, expected_json) in [
            (
                Some(LockReason::BrowserBroken),
                "cannot render pages",
                serde_json::json!("browserBroken"),
            ),
            (
                Some(LockReason::SandboxBlocked),
                "cannot render pages",
                serde_json::json!("sandboxBlocked"),
            ),
            (None, "reason unknown", serde_json::Value::Null),
        ] {
            let mut browser_view = sample_board(2, 0);
            browser_view.reports[1].renders_pages = false;
            browser_view.reports[1].lock_reason = lock_reason;
            let browser_text = render_board(&browser_view, false, false, true, 80, now, &plain);
            assert!(
                browser_text.contains(&format!("{}  ! {expected_reason}", &hex_id(101)[..12])),
                "{browser_text}"
            );
            if lock_reason.is_none() {
                assert!(
                    !browser_text.contains("cannot render pages"),
                    "{browser_text}"
                );
            }
            let browser_json = super::board(browser_view, None, true, false, false, false, &plain);
            let parsed: serde_json::Value = serde_json::from_str(&browser_json).unwrap();
            assert_eq!(parsed["board"][1]["rendersPages"], false);
            assert_eq!(parsed["board"][1]["lockReason"], expected_json);
        }

        let healthy = sample_board(2, 0);
        let healthy_text = render_board(&healthy, false, false, true, 80, now, &plain);
        assert!(
            !healthy_text.contains("! does not dispatch or fetch"),
            "{healthy_text}"
        );
        assert!(
            !healthy_text.contains("cannot render pages"),
            "{healthy_text}"
        );
    }

    #[test]
    fn query_renders_json_hits_empty_states_and_honest_coverage() {
        use owc_control::{CaptureCoverage, QueryHit, QueryMode, QueryReply, QueryStatus};

        let plain = Theme::plain();
        let status = QueryStatus::Holders {
            handing_over: 2,
            unconfirmed_segments: false,
            different_indexers: false,
            moving: false,
            unchecked_versions: false,
            damaged: None,
            answered: 1,
            expected: 2,
            missing: vec!["other.test".into()],
            holders: [("books.test".into(), "peer1".into())].into(),
            captures: CaptureCoverage {
                ready: 9,
                archived: 10,
            },
        };
        let reply = QueryReply {
            mode: QueryMode::Search,
            target_url: None,
            results: vec![QueryHit {
                url: "https://books.test/attic".into(),
                site: "books.test".into(),
                title: Some("A Light in the Attic".into()),
                format: "html".into(),
                observed_at: "2026-01-01T00:00:00Z".into(),
                captures: 2,
                snippet: Some("A Light in the Attic by Shel Silverstein".into()),
            }],
            status: status.clone(),
        };

        let raw_json = super::query(reply.clone(), true, false, &plain);
        let parsed: serde_json::Value = serde_json::from_str(&raw_json).unwrap();
        assert_eq!(parsed["mode"], "search");
        assert_eq!(parsed["targetUrl"], serde_json::Value::Null);
        assert_eq!(parsed["results"].as_array().unwrap().len(), 1);
        assert_eq!(parsed["results"][0]["title"], "A Light in the Attic");
        assert_eq!(parsed["results"][0]["captures"], 2);
        assert_eq!(parsed["coverage"]["complete"], false);
        assert_eq!(parsed["coverage"]["handingOver"], 2);
        assert_eq!(parsed["coverage"]["answered"], 1);
        assert_eq!(parsed["coverage"]["expected"], 2);
        assert_eq!(
            parsed["coverage"]["missing"],
            serde_json::json!(["other.test"])
        );
        assert_eq!(parsed["coverage"]["capturesReady"], 9);
        assert_eq!(parsed["coverage"]["capturesArchived"], 10);
        assert_eq!(parsed["coverage"]["indexingUncertain"], true);
        assert!(
            parsed["coverage"]["status"]
                .as_str()
                .unwrap()
                .contains("1 of 2 peers answered")
        );

        let text = super::query(reply, false, false, &plain);
        assert!(text.contains("A Light in the Attic"), "{text}");
        assert!(text.contains("https://books.test/attic"), "{text}");
        assert!(text.contains("2 captures"), "{text}");
        assert!(text.contains("Shel Silverstein"), "{text}");
        assert!(text.contains("1 of 2 peers answered"), "{text}");

        let empty_nav = super::query(
            QueryReply {
                mode: QueryMode::Navigation,
                target_url: Some("https://books.test/missing".into()),
                results: vec![],
                status: status.clone(),
            },
            false,
            false,
            &plain,
        );
        assert!(
            empty_nav.contains("No captures of https://books.test/missing in the network yet."),
            "{empty_nav}"
        );
        assert!(empty_nav.contains("1 of 2 peers answered"), "{empty_nav}");

        let empty_search = super::query(
            QueryReply {
                mode: QueryMode::Search,
                target_url: None,
                results: vec![],
                status,
            },
            false,
            false,
            &plain,
        );
        assert!(
            empty_search.contains("No matching pages."),
            "{empty_search}"
        );
    }

    #[test]
    fn view_output_strips_ansi_escapes_and_control_characters() {
        use owc_control::{ViewColumn, ViewInfo};

        let plain = Theme::plain();
        let views = vec![ViewInfo {
            name: "prices".into(),
            sql: "SELECT 1 AS price".into(),
            description: "\x1b[31mRed title\x1b[0m\r\n\x1b]0;evil-title\x07Clean body".into(),
            updated_at: 1_800_000_000_000,
            columns: vec![ViewColumn {
                name: "price".into(),
                data_type: "integer".into(),
                description: Some("Amount\x1b[1m in cents\x1b[0m".into()),
            }],
            uses: Vec::new(),
            used_by: Vec::new(),
            error: Some("\x1b[31mbroken\x07 reason\x1b[0m".into()),
        }];

        let listed = super::views_list(&views, false, &plain);
        assert!(!listed.contains('\x1b'), "{listed:?}");
        assert!(!listed.contains('\x07'), "{listed:?}");
        assert!(listed.contains("broken reason"), "{listed}");

        let detailed = super::view_detail(&views[0], false, &plain);
        assert!(!detailed.contains('\x1b'), "{detailed:?}");
        assert!(!detailed.contains('\x07'), "{detailed:?}");
        assert!(!detailed.contains('\r'), "{detailed:?}");
        assert!(detailed.contains("Red title"), "{detailed}");
        assert!(detailed.contains("Clean body"), "{detailed}");
        assert!(detailed.contains("Amount in cents"), "{detailed}");
    }
}
