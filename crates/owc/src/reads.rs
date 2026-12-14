use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use owc::format::start_command_hint;
use owc::network::Membership;
use owc_control::StatusInfo;
use owc_diary::{NEWEST, OLDER};
use serde_json::{Value, json};

use super::{PROBE_TIMEOUT, ProbeError, probe_status};

fn identity(folder: &Path) -> Result<String, String> {
    Ok(Membership::load(folder)?.0.peer.to_string())
}

fn describe(info: &StatusInfo, copies: u8) -> String {
    let mut lines = vec![format!("network {}", info.network_id)];
    if let Some(name) = &info.name {
        lines.push(format!("name {name}"));
    }
    lines.extend([
        format!("peer {}", info.peer_id),
        "status running".to_owned(),
        format!("active crawls {}", info.active_crawls),
        format!("neighbours {}", info.neighbours.len()),
        format!("own offer {}", json!(info.offer)),
    ]);
    lines.push(format!("archive target {copies} including the original"));
    match &info.archives {
        Some(a) => lines.push(format!(
            "archives: {} open (pending), {} protected, {} under-replicated, {} unknown; {} offline copies",
            a.open, a.protected, a.under_replicated, a.unknown, a.offline_copies
        )),
        None => lines.push("archives: protection unknown".into()),
    }
    if let Some(age) = info.archives.as_ref().and_then(|a| a.oldest_check_seconds) {
        lines.push(format!("oldest protection check: {age}s ago"));
    }
    match &info.parsed {
        Some(p) => lines.push(format!(
            "parsed parts (target {copies}): {} protected, {} under-replicated, {} unknown; {} sealed visits here, {} newer visits not sealed; {} confirmed copies, {} reachable, {} SQL-ready now, {} offline in grace",
            p.protected, p.under_replicated, p.unknown, p.local_visits, p.open_visits,
            p.confirmed_copies, p.reachable_copies, p.ready_copies, p.offline_copies
        )),
        None => lines.push("parsed parts: protection unknown".into()),
    }
    for (id, offer) in &info.neighbours {
        let current = offer
            .as_ref()
            .map_or_else(|| "no current offer".into(), |o| json!(o).to_string());
        lines.push(format!("neighbour {id}  {current}"));
    }
    lines.join("\n")
}

pub async fn status(folder: &Path, data: Option<&Path>, json: bool) -> Result<String, String> {
    let mut result =
        json!({"version": 1, "controlProtocol": owc_control::PROTOCOL_VERSION, "peer": null});
    if json && !folder.try_exists().map_err(|e| e.to_string())? {
        return Ok(result.to_string());
    }
    let (saved, _) = Membership::load(folder)?;
    let peer = saved.peer.to_string();
    let network = saved.network.id();
    let (state, status) = match probe_status(folder, PROBE_TIMEOUT).await {
        Ok(info) if info.peer_id == peer && info.network_id == network => ("running", Some(info)),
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
            return Ok(describe(&info, saved.network.protection.copies.get()));
        }
        let hint = if state == "stopped" {
            format!("; start it with `{}`", start_command_hint(data))
        } else {
            String::new()
        };
        let label = saved
            .network
            .name
            .as_ref()
            .map(|name| format!("name {name}\n"))
            .unwrap_or_default();
        return Err(format!(
            "network {network}\n{label}peer {peer}\nstatus {state}{hint}"
        ));
    }
    result["peer"] = json!({
        "networkId": network, "name": saved.network.name, "peerId": peer, "state": state,
        "activeCrawls": status.as_ref().map(|s| s.active_crawls),
        "protection": saved.network.protection,
        "archives": status.as_ref().and_then(|s| s.archives.as_ref()),
        "parsed": status.as_ref().and_then(|s| s.parsed.as_ref()),
        "sql": status.as_ref().and_then(|s| s.sql.as_ref()),
        "offer": status.as_ref().map(|s| &s.offer),
        "neighbourCount": status.as_ref().map(|s| s.neighbours.len()),
        "neighbours": status.as_ref().map(|s| &s.neighbours),
    });
    Ok(result.to_string())
}

pub fn diary(folder: &Path, limit: usize) -> Result<String, String> {
    let peer = identity(folder)?;
    let entries = recent(folder, limit).map_err(|e| format!("{}: {e}", folder.display()))?;
    if identity(folder)? != peer {
        return Err("peer changed while reading its diary".into());
    }
    Ok(json!({"version": 1, "peerId": peer, "entries": entries}).to_string())
}

fn recent(folder: &Path, limit: usize) -> io::Result<Vec<Value>> {
    let mut entries = Vec::new();
    let mut previous = None;
    for name in [NEWEST, OLDER] {
        let mut file = match File::open(folder.join(name)) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        let metadata = file.metadata()?;
        let inode = metadata.ino();
        if previous == Some(inode) {
            break;
        }
        previous = Some(inode);
        let mut end = metadata.len();
        let mut tail = Vec::<u8>::new();
        while end > 0 {
            let start = end.saturating_sub((64 * 1024).max(tail.len() as u64));
            let mut bytes = vec![0; (end - start) as usize];
            file.seek(SeekFrom::Start(start))?;
            file.read_exact(&mut bytes)?;
            bytes.append(&mut tail);
            let mut offset = bytes.len();
            for line in bytes.split_inclusive(|byte| *byte == b'\n').rev() {
                offset -= line.len();
                if offset == 0 && start != 0 {
                    tail.extend_from_slice(line);
                } else if line.ends_with(b"\n")
                    && let Ok(fields) = serde_json::from_slice::<Value>(line)
                    && fields["time"].is_string()
                    && fields["what"].is_string()
                {
                    let id = format!("{inode}:{}", start + offset as u64);
                    entries.push(json!({"id": id, "fields": fields}));
                    if entries.len() == limit {
                        return Ok(entries);
                    }
                }
            }
            end = start;
        }
    }
    Ok(entries)
}
