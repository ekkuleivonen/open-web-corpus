use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use owc_control::{list_networks, network_dir};
use owc_diary::{NEWEST, OLDER};
use owc_membership::{PeerKey, TRUST_FILE, format_id, load_trust};
use serde_json::{Value, json};

use super::{PROBE_TIMEOUT, ProbeError, probe_status};

fn identity(folder: &Path) -> Result<(Option<String>, String), String> {
    let peer = PeerKey::load(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let network = folder
        .join(TRUST_FILE)
        .try_exists()
        .map_err(|e| e.to_string())?
        .then(|| load_trust(folder))
        .transpose()?
        .map(|trust| format_id(&trust.network_id()));
    Ok((network, format_id(&peer.public())))
}

pub async fn networks(data: &Path) -> Result<String, String> {
    let mut networks = Vec::new();
    for name in list_networks(data)? {
        let folder = network_dir(data, &name);
        let (network, peer) = identity(&folder)?;
        let state = match probe_status(&folder, PROBE_TIMEOUT).await {
            Ok(info) if info.peer_id == peer && info.network_id == network => "running",
            Err(ProbeError::NotRunning) => "stopped",
            Err(ProbeError::Failed(owc_control::ClientError::Io(e)))
                if e.kind() == io::ErrorKind::PermissionDenied =>
            {
                return Err(e.to_string());
            }
            _ => "unresponsive",
        };
        networks.push(json!({"name": name, "networkId": network, "peerId": peer, "state": state}));
    }
    Ok(json!({"version": 1, "controlProtocol": owc_control::PROTOCOL_VERSION, "networks": networks}).to_string())
}

pub fn diary(folder: &Path, limit: usize) -> Result<String, String> {
    let (network, peer) = identity(folder)?;
    let entries = recent(folder, limit).map_err(|e| format!("{}: {e}", folder.display()))?;
    if identity(folder)? != (network.clone(), peer.clone()) {
        return Err("peer changed while reading its diary".into());
    }
    Ok(json!({"version": 1, "networkId": network, "peerId": peer, "entries": entries}).to_string())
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
