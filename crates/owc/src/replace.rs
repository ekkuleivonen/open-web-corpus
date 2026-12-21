use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use owc::network::Membership;
use owc_control::{Client, peer_dir};
use serde_json::{Value, json};
use tokio::time::{Instant, sleep};

use super::reads::network_label;
use super::{PROBE_TIMEOUT, ProbeError, probe_status};

const OLDER: &str = "networks";
const STOP_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, PartialEq)]
pub enum Existing {
    Older,
    Unreadable,
    Peer { network_id: String, name: String },
}

#[derive(Debug, PartialEq)]
pub struct Found {
    pub existing: Existing,
    files: u64,
    bytes: u64,
    folder: Option<PathBuf>,
}

pub fn found(data: &Path) -> Result<Option<Found>, String> {
    let peer = peer_dir(data);
    let older = data.join(OLDER);
    let exists = |path: &Path| -> Result<bool, String> {
        Ok(path.try_exists().map_err(|e| e.to_string())? || path.is_symlink())
    };
    let existing = if exists(&peer)? {
        match Membership::load(&peer) {
            Ok((saved, _)) => Existing::Peer {
                network_id: saved.network.id(),
                name: network_label(saved.network.name.as_deref()).to_owned(),
            },
            Err(_) => Existing::Unreadable,
        }
    } else if exists(&older)? {
        Existing::Older
    } else {
        return Ok(None);
    };
    let mut archive = Archive::default();
    for root in [peer, older] {
        archive.walk(&root);
    }
    Ok(Some(Found {
        existing,
        files: archive.files,
        bytes: archive.bytes,
        folder: archive.folder,
    }))
}

#[derive(Default)]
struct Archive {
    files: u64,
    bytes: u64,
    folder: Option<PathBuf>,
}

impl Archive {
    fn walk(&mut self, dir: &Path) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.is_dir() {
                self.walk(&path);
            } else if meta.is_file() && path.to_string_lossy().ends_with(".warc.gz") {
                self.files += 1;
                self.bytes += meta.len();
                let parent = path.parent().unwrap_or(dir).to_path_buf();
                self.folder = Some(match self.folder.take() {
                    None => parent,
                    Some(mut common) => {
                        while !parent.starts_with(&common) && common.pop() {}
                        common
                    }
                });
            }
        }
    }
}

impl Found {
    pub fn same_network(&self, network_id: &str) -> Option<&str> {
        match &self.existing {
            Existing::Peer {
                network_id: id,
                name,
            } if id == network_id => Some(name),
            _ => None,
        }
    }

    pub fn key(&self) -> String {
        match &self.existing {
            Existing::Older => "older".into(),
            Existing::Unreadable => "unreadable".into(),
            Existing::Peer { network_id, .. } => format!("peer {network_id}"),
        }
    }

    pub fn describe(&self) -> String {
        let what = match &self.existing {
            Existing::Older => "This folder has data from an older OWC version that this build can’t use.".to_owned(),
            Existing::Unreadable => "This folder has a peer this build can’t read. It is damaged or from an older build.".to_owned(),
            Existing::Peer { name, .. } => format!(
                "This computer’s peer is in {name}. Replacing it leaves {name}. If you haven’t yet, back up its fleet secret with `owc fleet backup <file>`."
            ),
        };
        let archive = match &self.folder {
            Some(folder) => format!(
                "Its captures are {} standard WARC {} ({}) in {}. Copy them first if you want to keep them.",
                self.files,
                if self.files == 1 { "file" } else { "files" },
                size(self.bytes),
                folder.display()
            ),
            None => "It holds no captures.".to_owned(),
        };
        format!("{what}\n{archive}")
    }

    pub fn json(&self) -> Value {
        let (kind, network) = match &self.existing {
            Existing::Older => ("older", None),
            Existing::Unreadable => ("unreadable", None),
            Existing::Peer { name, .. } => ("peer", Some(name)),
        };
        json!({
            "kind": kind,
            "network": network,
            "archiveFiles": self.files,
            "archiveBytes": self.bytes,
            "archiveFolder": self.folder,
        })
    }
}

fn size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["bytes", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} bytes")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

pub async fn delete(data: &Path) -> Result<(), String> {
    let peer = peer_dir(data);
    match probe_status(&peer, PROBE_TIMEOUT).await {
        Err(ProbeError::NotRunning) => {}
        Ok(_) => {
            Client::connect(&peer)
                .await
                .map_err(|e| e.to_string())?
                .stop()
                .await
                .map_err(|e| format!("could not stop the peer: {e}"))?;
            let deadline = Instant::now() + STOP_TIMEOUT;
            while !matches!(
                probe_status(&peer, PROBE_TIMEOUT).await,
                Err(ProbeError::NotRunning)
            ) {
                if Instant::now() >= deadline {
                    return Err("the peer did not stop in time; nothing was deleted".into());
                }
                sleep(Duration::from_millis(100)).await;
            }
        }
        Err(_) => {
            return Err(
                "the peer’s control socket is unresponsive; stop it, then try again. Nothing was deleted"
                    .into(),
            );
        }
    }
    let trash = tempfile::Builder::new()
        .prefix(".owc-deleting")
        .tempdir_in(data)
        .map_err(|e| e.to_string())?;
    for name in ["peer", OLDER] {
        let from = data.join(name);
        if from.try_exists().map_err(|e| e.to_string())? || from.is_symlink() {
            fs::rename(&from, trash.path().join(name))
                .map_err(|e| format!("{}: {e}", from.display()))?;
        }
    }
    trash
        .close()
        .map_err(|e| format!("could not delete the old data: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_data_is_found_with_its_archive_and_deleted_without_touching_other_files() {
        let data = tempfile::tempdir_in("/tmp").unwrap();
        assert_eq!(found(data.path()).unwrap(), None);
        let segments = data.path().join("networks/a/archive/-example.com");
        fs::create_dir_all(segments.join("0")).unwrap();
        fs::create_dir_all(segments.join("1")).unwrap();
        fs::write(segments.join("0/x.warc.gz"), [0; 2048]).unwrap();
        fs::write(segments.join("1/y.warc.gz"), [0; 10]).unwrap();
        fs::write(segments.join("1/index.arrows"), [0; 99]).unwrap();
        fs::write(data.path().join("notes.txt"), "mine").unwrap();
        let found = found(data.path()).unwrap().unwrap();
        assert_eq!(found.existing, Existing::Older);
        assert_eq!((found.files, found.bytes), (2, 2058));
        assert_eq!(found.folder.as_deref(), Some(segments.as_path()));
        assert!(found.describe().contains("2 standard WARC files (2.0 KiB)"));

        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(delete(data.path()))
            .unwrap();
        let left: Vec<_> = fs::read_dir(data.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, ["notes.txt"]);
    }

    #[test]
    fn a_damaged_peer_is_unreadable_not_older() {
        let data = tempfile::tempdir_in("/tmp").unwrap();
        fs::create_dir_all(data.path().join("peer")).unwrap();
        fs::create_dir_all(data.path().join("networks")).unwrap();
        let found = found(data.path()).unwrap().unwrap();
        assert_eq!(found.existing, Existing::Unreadable);
        assert!(found.describe().contains("no captures"));
    }
}
