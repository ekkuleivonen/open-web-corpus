use std::fs::{self, File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use owc::display::format_bytes;
use owc::network::Membership;
use owc_control::{Client, peer_dir};
use serde_json::{Value, json};
use tokio::time::{Instant, sleep};

use super::reads::network_label;
use super::{PROBE_TIMEOUT, ProbeError, probe_status};

const OLDER: &str = "networks";
pub const SOLO_STAGE_PREFIX: &str = ".owc-solo-stage-";
const STOP_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, PartialEq)]
pub enum Existing {
    Older,
    Unreadable,
    Peer {
        network_id: String,
        name: String,
        peer: String,
        solo: bool,
    },
}

#[derive(Debug, PartialEq)]
pub struct Found {
    pub existing: Existing,
    files: u64,
    bytes: u64,
    folder: Option<PathBuf>,
}

pub fn lock_setup(data: &Path) -> Result<File, String> {
    fs::create_dir_all(data).map_err(|e| e.to_string())?;
    let dir = File::open(data).map_err(|e| format!("{}: {e}", data.display()))?;
    dir.lock().map_err(|e| format!("{}: {e}", data.display()))?;
    Ok(dir)
}

fn cleanup_solo_stages(data: &Path) {
    let Ok(entries) = fs::read_dir(data) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name.to_string_lossy().starts_with(SOLO_STAGE_PREFIX) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

pub fn recover_staged_solo_locked(data: &Path) -> Result<bool, String> {
    cleanup_solo_stages(data);
    let staged = owc::solo_import::staged_dir(data);
    let peer = peer_dir(data);
    let staged_exists = staged.try_exists().map_err(|e| e.to_string())?;
    let peer_exists = peer.try_exists().map_err(|e| e.to_string())? || peer.is_symlink();
    if staged_exists && !peer_exists {
        let (saved, _) = Membership::load(&staged).map_err(|e| {
            format!(
                "staged solo folder {} is incomplete ({e}); inspect it before continuing",
                staged.display()
            )
        })?;
        if !saved.solo {
            return Err(format!(
                "staged folder {} is not a solo peer; inspect it before continuing",
                staged.display()
            ));
        }
        let _ = owc::solo_import::remove_manifest(&staged);
        fs::rename(&staged, &peer).map_err(|e| format!("{}: {e}", staged.display()))?;
        File::open(data)
            .and_then(|dir| dir.sync_all())
            .map_err(|e| e.to_string())?;
        return Ok(true);
    }
    Ok(false)
}

pub fn found(data: &Path) -> Result<Option<Found>, String> {
    if !data.try_exists().map_err(|e| e.to_string())? {
        return Ok(None);
    }
    let _lock = lock_setup(data)?;
    found_locked(data)
}

pub fn found_locked(data: &Path) -> Result<Option<Found>, String> {
    recover_staged_solo_locked(data)?;
    let peer = peer_dir(data);
    let older = data.join(OLDER);
    let staged = owc::solo_import::staged_dir(data);
    let exists = |path: &Path| -> Result<bool, String> {
        Ok(path.try_exists().map_err(|e| e.to_string())? || path.is_symlink())
    };
    let existing = if exists(&peer)? {
        match Membership::load(&peer) {
            Ok((saved, _)) => Existing::Peer {
                network_id: saved.network.id(),
                peer: saved.peer.to_string(),
                name: if saved.solo {
                    "Solo mode".to_owned()
                } else {
                    network_label(saved.network.name.as_deref()).to_owned()
                },
                solo: saved.solo,
            },
            Err(_) => Existing::Unreadable,
        }
    } else if exists(&older)? {
        Existing::Older
    } else {
        return Ok(None);
    };
    let mut archive = Archive::default();
    for root in [peer, older, staged] {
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
    pub fn is_solo(&self) -> bool {
        matches!(self.existing, Existing::Peer { solo: true, .. })
    }

    pub fn archive_files(&self) -> u64 {
        self.files
    }

    pub fn archive_bytes(&self) -> u64 {
        self.bytes
    }

    pub fn same_network(&self, network_id: &str) -> Option<&str> {
        match &self.existing {
            Existing::Peer {
                network_id: id,
                name,
                solo: false,
                ..
            } if id == network_id => Some(name),
            _ => None,
        }
    }

    pub fn key(&self) -> String {
        let archive = || format!("{} {} {:?}", self.files, self.bytes, self.folder);
        match &self.existing {
            Existing::Older => format!("older {}", archive()),
            Existing::Unreadable => format!("unreadable {}", archive()),
            Existing::Peer { peer, solo, .. } => format!("peer {peer} solo={solo}"),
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
                format_bytes(self.bytes),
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

pub async fn stop_and_lock(peer: &Path) -> Result<Option<File>, String> {
    match probe_status(peer, PROBE_TIMEOUT).await {
        Err(ProbeError::NotRunning) => {}
        Ok(_) => {
            Client::connect(peer)
                .await
                .map_err(|e| e.to_string())?
                .stop()
                .await
                .map_err(|e| format!("could not stop the peer: {e}"))?;
        }
        Err(_) => {
            return Err(
                "the peer’s control socket is unresponsive; stop it, then try again. Nothing was deleted"
                    .into(),
            );
        }
    }
    stopped(peer).await
}

pub async fn delete_locked(data: &Path, reviewed: &Found) -> Result<(), String> {
    let peer = peer_dir(data);
    let _lock = stop_and_lock(&peer).await?;
    if found_locked(data)?.map(|now| now.key()) != Some(reviewed.key()) {
        return Err(
            "the data folder changed since the review; nothing was deleted. Review again".into(),
        );
    }
    let trash = tempfile::Builder::new()
        .prefix(".owc-deleting")
        .tempdir_in(data)
        .map_err(|e| e.to_string())?;
    for name in [owc::solo_import::STAGED_DIR, "peer", OLDER] {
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
pub async fn delete(data: &Path, reviewed: &Found) -> Result<(), String> {
    let _lock = lock_setup(data)?;
    delete_locked(data, reviewed).await
}

async fn stopped(peer: &Path) -> Result<Option<File>, String> {
    let path = peer.join("lock");
    let lock = match File::open(&path) {
        Ok(lock) => lock,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let deadline = Instant::now() + STOP_TIMEOUT;
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(Some(lock)),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                sleep(Duration::from_millis(100)).await;
            }
            Err(TryLockError::WouldBlock) => {
                return Err("the peer is still using its data; nothing was deleted".into());
            }
            Err(TryLockError::Error(e)) => return Err(format!("{}: {e}", path.display())),
        }
    }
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
        assert!(found.describe().contains("2 standard WARC files (2 KiB)"));

        let runtime = tokio::runtime::Runtime::new().unwrap();
        fs::write(segments.join("1/z.warc.gz"), [0; 1]).unwrap();
        let changed = runtime.block_on(delete(data.path(), &found)).unwrap_err();
        assert!(changed.contains("changed since the review"), "{changed}");
        fs::remove_file(segments.join("1/z.warc.gz")).unwrap();
        runtime.block_on(delete(data.path(), &found)).unwrap();
        let left: Vec<_> = fs::read_dir(data.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, ["notes.txt"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_locked_store_is_not_deleted() {
        let data = tempfile::tempdir_in("/tmp").unwrap();
        let peer = peer_dir(data.path());
        fs::create_dir_all(&peer).unwrap();
        let held = File::create(peer.join("lock")).unwrap();
        held.lock().unwrap();
        let found = found(data.path()).unwrap().unwrap();
        let refused = delete(data.path(), &found).await.unwrap_err();
        assert!(refused.contains("still using"), "{refused}");
        assert!(peer.join("lock").exists());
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
