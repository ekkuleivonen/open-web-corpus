use std::collections::HashSet;
use std::io;
use std::path::Path;

use owc::format::start_command_hint;
use owc::network::Membership;
use owc_control::{BrowserCheck, CrawlState, CrawlStatus, RecentLogs, StatusInfo};
use serde_json::{Map, Value, json};

use super::{PROBE_TIMEOUT, ProbeError, probe_status};

pub fn board(view: owc_control::reports::NetworkView, json: bool) -> String {
    let caught_up = view.neighbours && !view.catching_up;
    if json {
        let board: Vec<_> = view
            .reports
            .iter()
            .map(|report| {
                json!({
                    "peerId": report.peer_id,
                    "postedAtSeconds": report.published,
                    "storageOffered": report.contribution.disk_bytes,
                    "cpuMillicores":report.contribution.cpu_millicores,
                    "memoryBytes":report.contribution.memory_bytes,
                    "bytesStored": report.usage.stored_bytes,
                    "softwareVersion": report.software_version,
                    "rendersPages": report.renders_pages,
                })
            })
            .collect();
        return json!({"version": 1, "caughtUpWithNeighbour": caught_up, "lastMatchedNeighbourAtSeconds": view.last_board_match, "board": board})
            .to_string();
    }
    let mut lines = vec![
        format!(
            "Caught up with one neighbour: {}",
            if caught_up {
                "yes"
            } else if view.neighbours {
                "no"
            } else {
                "no neighbours"
            }
        ),
        format!(
            "Last matched a neighbour: {}",
            view.last_board_match
                .and_then(|at| chrono::DateTime::from_timestamp(at as i64, 0))
                .map_or_else(|| "never".into(), |at| at.to_rfc3339())
        ),
        "peer  posted (UTC)  offered (bytes)  stored (bytes)  version  renders pages".to_owned(),
    ];
    for report in view.reports {
        let posted = chrono::DateTime::from_timestamp(report.published as i64, 0).unwrap();
        lines.push(format!(
            "{}  {}  {}  {}  {}  {}",
            report.peer_id,
            posted.to_rfc3339(),
            report
                .contribution
                .disk_bytes
                .map_or_else(|| "unknown".into(), |n| n.to_string()),
            report.usage.stored_bytes,
            report
                .software_version
                .as_deref()
                .unwrap_or("unknown")
                .escape_default(),
            if report.renders_pages { "yes" } else { "no" }
        ));
    }
    lines.join("\n")
}

fn complete(check: Option<&BrowserCheck>) -> String {
    match check {
        Some(check) => match (&check.page, &check.browser, &check.problem) {
            (Some(page), browser, _) => format!(
                "complete yes  {} rendered {page}",
                browser.as_deref().unwrap_or("the browser")
            ),
            (_, _, Some(problem)) => format!(
                "complete no  browser {} has not rendered a real page: {problem}",
                check.version
            ),
            _ => format!("complete no  checking browser {}", check.version),
        },
        None => "complete unknown".into(),
    }
}

pub(crate) fn network_label(name: Option<&str>) -> &str {
    name.unwrap_or("Unnamed network")
}

fn network_heading(name: Option<&str>, id: &str) -> String {
    format!("{} · {}", network_label(name), id.get(..12).unwrap_or(id))
}

fn describe(info: &StatusInfo) -> String {
    let mut lines = vec![
        format!(
            "{} · {} on the board",
            network_heading(info.name.as_deref(), &info.network_id),
            match info.board_peers {
                1 => "1 peer".to_owned(),
                n => format!("{n} peers"),
            }
        ),
        format!("network {}", info.network_id),
    ];
    lines.extend([
        format!("fleet {}", info.fleet_id),
        format!("peer {}", info.peer_id),
        "status running".to_owned(),
        format!("active crawls {}", info.active_crawls),
        complete(info.browser.as_ref()),
        format!("neighbours {}", info.neighbours.len()),
        format!("contribution {}", json!(info.contribution)),
    ]);
    if info.neighbours.is_empty() {
        lines.push("Looking for other peers".into());
    }
    let removed: HashSet<_> = info.removed.iter().collect();
    for (id, fleet) in &info.fleet_ids {
        let state = if removed.contains(id) { " removed" } else { "" };
        lines.push(format!("known peer {id}  fleet {fleet}{state}"));
    }
    for (id, contribution) in &info.neighbours {
        let current = contribution.as_ref().map_or_else(
            || "no current contribution".into(),
            |o| json!(o).to_string(),
        );
        lines.push(format!("neighbour {id}  {current}"));
    }
    lines.join("\n")
}

pub async fn status(folder: &Path, data: Option<&Path>, json: bool) -> Result<String, String> {
    let mut result =
        json!({"version": 1, "controlProtocol": owc_control::PROTOCOL_VERSION, "peer": null});
    if json && !folder.try_exists().map_err(|e| e.to_string())? {
        result["recommended"] = json!(owc::Limits::recommended(folder));
        return Ok(result.to_string());
    }
    let (saved, _) = Membership::load(folder)?;
    let peer = saved.peer.to_string();
    let network = saved.network.id();
    let (state, status) = match probe_status(folder, PROBE_TIMEOUT).await {
        Ok(info)
            if info.peer_id == peer
                && info.network_id == network
                && info.fleet_id == saved.fleet_id.to_string() =>
        {
            ("running", Some(info))
        }
        Err(ProbeError::NotRunning) => ("stopped", None),
        Err(ProbeError::Failed(owc_control::ClientError::Io(e)))
            if e.kind() == io::ErrorKind::PermissionDenied =>
        {
            return Err(e.to_string());
        }
        _ => ("unresponsive", None),
    };
    if !json {
        if let Some(info) = status {
            return Ok(describe(&info));
        }
        let hint = if state == "stopped" {
            format!("; start it with `{}`", start_command_hint(data))
        } else {
            String::new()
        };
        return Err(format!(
            "{}\nnetwork {network}\nfleet {}\npeer {peer}\nstatus {state}{hint}",
            network_heading(saved.network.name.as_deref(), &network),
            saved.fleet_id
        ));
    }
    let mut protection = json!(saved.network.protection);
    if let Some(bytes) = protection
        .as_object_mut()
        .unwrap()
        .remove("piece_archive_bytes")
    {
        protection["segment_archive_bytes"] = bytes;
    }
    result["peer"] = json!({
        "networkId": network, "name": saved.network.name, "peerId": peer, "state": state,
        "fleetId": saved.fleet_id.to_string(),
        "fleetIds": status.as_ref().map(|s| &s.fleet_ids),
        "removed": status.as_ref().map(|s| &s.removed),
        "activeCrawls": status.as_ref().map(|s| s.active_crawls),
        "complete": status.as_ref().and_then(|s| s.browser.as_ref()).map(BrowserCheck::complete),
        "browser": status.as_ref().and_then(|s| s.browser.as_ref()),
        "protection": protection,
        "sql": status.as_ref().and_then(|s| s.sql.as_ref()),
        "contribution": status.as_ref().map(|s| &s.contribution),
        "neighbourCount": status.as_ref().map(|s| s.neighbours.len()),
        "boardPeers": status.as_ref().map(|s| s.board_peers),
        "neighbours": status.as_ref().map(|s| &s.neighbours),
    });
    Ok(result.to_string())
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
    let time: String = text("time")
        .replacen('T', " ", 1)
        .chars()
        .take(23)
        .collect();
    let mut line = format!("{time}  {:<13}", text("what"));
    let rest = fields
        .keys()
        .map(String::as_str)
        .filter(|key| !FIRST.contains(key) && *key != "time" && *key != "what");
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

pub async fn crawls(client: owc_control::Client, dir: &Path, json: bool) -> Result<String, String> {
    use owc_control::Client;
    let entries = client.list_crawls().await.map_err(|e| e.to_string())?;
    let mut lines = Vec::new();
    let mut rows = Vec::new();
    for entry in entries {
        let key = format!("{}/{}", entry.site, entry.name);
        let status = match Client::connect(dir).await {
            Ok(client) => client.crawl_status(key.clone()).await.ok(),
            Err(_) => None,
        };
        if json {
            let mut row = json!(entry);
            row["status"] = json!(status);
            rows.push(row);
        } else {
            let summary = crawl_summary(status.as_ref());
            let pattern = entry.pattern.as_deref().unwrap_or("");
            lines.push(format!("{key}  {summary}  {pattern}").trim_end().to_owned());
        }
    }
    Ok(if json {
        Value::Array(rows).to_string()
    } else {
        lines.join("\n")
    })
}

fn crawl_summary(status: Option<&CrawlStatus>) -> String {
    let Some(s) = status else {
        return "progress unavailable".into();
    };
    let state = s.state;
    if state == CrawlState::Unknown {
        return state.to_string();
    }
    let prefix = if s.partial { "partial: " } else { "" };
    if s.archive_answered == 0 {
        format!("{prefix}{state}, progress unknown")
    } else if s.indexers > 0 && s.index_answered == 0 {
        format!("{prefix}{state}, {} saved, indexing unknown", s.captures)
    } else {
        format!(
            "{prefix}{state}, {} saved, {} indexed",
            s.captures, s.ready_captures
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{CrawlState, CrawlStatus, crawl_summary};

    fn status() -> CrawlStatus {
        CrawlStatus {
            site: "example.org".into(),
            name: "books".into(),
            pattern: None,
            from: None,
            limit: None,
            began: None,
            ended: None,
            updated: None,
            state: CrawlState::StillCollecting,
            partial: true,
            captures: 0,
            over_limit: None,
            awaiting_indexing: 0,
            ready_captures: 0,
            crawl_copies: 1,
            end_note_copies: 0,
            dispatchers: 1,
            dispatch_answered: 1,
            archive_copies: 0,
            archivers: 1,
            archive_answered: 0,
            indexers: 1,
            index_answered: 0,
            holders: Vec::new(),
            text: String::new(),
        }
    }

    #[test]
    fn crawl_summary_keeps_the_lifecycle_without_archive_replies() {
        for state in [
            CrawlState::StillCollecting,
            CrawlState::LimitReached,
            CrawlState::Finished,
        ] {
            let s = CrawlStatus { state, ..status() };
            assert_eq!(
                crawl_summary(Some(&s)),
                format!("partial: {state}, progress unknown")
            );
        }
    }

    #[test]
    fn crawl_summary_distinguishes_silent_indexers_from_no_indexers() {
        let mut s = CrawlStatus {
            archivers: 2,
            archive_answered: 1,
            captures: 7,
            ..status()
        };
        assert_eq!(
            crawl_summary(Some(&s)),
            "partial: still collecting, 7 saved, indexing unknown"
        );
        s.indexers = 0;
        assert_eq!(
            crawl_summary(Some(&s)),
            "partial: still collecting, 7 saved, 0 indexed"
        );
    }

    #[test]
    fn crawl_summary_shows_counts_when_both_jobs_answer() {
        let mut s = CrawlStatus {
            partial: false,
            archive_answered: 1,
            index_answered: 1,
            captures: 7,
            ready_captures: 5,
            ..status()
        };
        assert_eq!(
            crawl_summary(Some(&s)),
            "still collecting, 7 saved, 5 indexed"
        );
        s.archivers = 2;
        s.partial = true;
        assert_eq!(
            crawl_summary(Some(&s)),
            "partial: still collecting, 7 saved, 5 indexed"
        );
    }

    #[test]
    fn crawl_summary_distinguishes_unknown_from_unavailable_status() {
        let s = CrawlStatus {
            state: CrawlState::Unknown,
            ..status()
        };
        assert_eq!(crawl_summary(Some(&s)), "progress unknown");
        assert_eq!(crawl_summary(None), "progress unavailable");
    }
}
