mod local_peer;

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, IsTerminal};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use owc::display::{Theme, format_bytes, write_stderr};
use owc::network::{DELETING, Membership, check_deletion, interrupted_deletion};
use owc_control::{ClientError, peer_dir, socket_path};
#[cfg(unix)]
use rustix::fs::{CWD, RenameFlags, renameat_with};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::time::{Instant, sleep};

use super::{
    computers::{HandedOver, Remove, finish_handover},
    reads::network_label,
};
use local_peer::LocalPeer;

const CHANGED: &str = "the data folder changed since the review; nothing was deleted. Review again";

pub(super) const UNREADABLE: &str = "OWC cannot read the peer’s identity. Nothing was deleted. Check the files and delete the peer on that computer.";
const OLDER: &str = "networks";
const SET_ASIDE: &str = "older-data";
pub const STAGE_PREFIX: &str = ".owc-solo-stage-";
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
        removed: bool,
    },
}

#[derive(Debug, PartialEq)]
pub struct Found {
    pub existing: Existing,
    files: u64,
    bytes: u64,
    folder: Option<PathBuf>,
    older: Option<PathBuf>,
}

pub fn lock_setup(data: &Path) -> Result<File, String> {
    fs::create_dir_all(data).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    let lock = File::open(data).map_err(|e| format!("{}: {e}", data.display()))?;
    #[cfg(not(unix))]
    let lock = {
        let path = data.join(".setup.lock");
        OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?
    };
    lock.lock()
        .map_err(|e| format!("{}: {e}", data.display()))?;
    Ok(lock)
}

fn cleanup_stages(data: &Path) {
    let Ok(entries) = fs::read_dir(data) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name.to_string_lossy().starts_with(STAGE_PREFIX) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

fn check_marker(peer: &Path, id: &str) -> Result<(), String> {
    let marker = peer.join(DELETING);
    if marker.is_symlink() || !marker.is_file() {
        return Err("The peer did not confirm its deletion.".into());
    }
    if fs::read_to_string(marker).map_err(|e| e.to_string())? != id {
        return Err("The deletion was for a different peer. The files have been kept.".into());
    }
    Ok(())
}

pub(crate) fn rename_dir(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        fs::rename(from, to)
    }
    #[cfg(not(unix))]
    {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut delay = Duration::from_millis(25);
        loop {
            match fs::rename(from, to) {
                Ok(()) => return Ok(()),
                Err(error)
                    if (error.kind() == io::ErrorKind::PermissionDenied
                        || matches!(error.raw_os_error(), Some(5 | 32)))
                        && std::time::Instant::now() < deadline =>
                {
                    std::thread::sleep(delay);
                    delay = (delay * 2).min(Duration::from_millis(100));
                }
                Err(error) => return Err(error),
            }
        }
    }
}

fn delete_folder(data: &Path, peer: &Path) -> Result<(), String> {
    let finish = || -> io::Result<()> {
        let trash = tempfile::Builder::new()
            .prefix(STAGE_PREFIX)
            .tempdir_in(data)?;
        rename_dir(peer, &trash.path().join("peer"))?;
        owc_store::sync_dir(data)?;
        trash.close()
    };
    finish().map_err(|e| format!("Could not finish deleting the peer. {e}"))
}

pub fn recover_staged_solo_locked(data: &Path) -> Result<bool, String> {
    check_deletion(&peer_dir(data))?;
    cleanup_stages(data);
    let staged = owc::moving::staged_dir(data);
    let peer = peer_dir(data);
    let staged_exists = staged.try_exists().map_err(|e| e.to_string())?;
    let peer_exists = peer.try_exists().map_err(|e| e.to_string())? || peer.is_symlink();
    if staged_exists && !peer_exists {
        Membership::load(&staged).map_err(|e| {
            format!(
                "staged folder {} is incomplete ({e}); inspect it before continuing",
                staged.display()
            )
        })?;
        let _ = owc::moving::remove_manifest(&staged);
        rename_dir(&staged, &peer).map_err(|e| format!("{}: {e}", staged.display()))?;
        let previous = peer.join(owc::moving::PREVIOUS_DIR);
        if previous.try_exists().map_err(|e| e.to_string())? {
            rename_dir(&previous, &staged).map_err(|e| format!("{}: {e}", previous.display()))?;
            let _ = owc_store::sync_dir(&peer);
        }
        owc_store::sync_dir(data).map_err(|e| e.to_string())?;
        return Ok(true);
    }
    if peer_exists && !peer.is_symlink() {
        let previous = peer.join(owc::moving::PREVIOUS_DIR);
        if !staged_exists && previous.try_exists().map_err(|e| e.to_string())? {
            let _ = owc::moving::remove_manifest(&peer);
            rename_dir(&previous, &staged).map_err(|e| format!("{}: {e}", previous.display()))?;
            let _ = owc_store::sync_dir(&peer);
            owc_store::sync_dir(data).map_err(|e| e.to_string())?;
            return Ok(true);
        }
        let _ = owc::moving::remove_manifest(&peer);
    }
    Ok(false)
}

pub fn found(data: &Path) -> Result<Option<Found>, String> {
    if !data.try_exists().map_err(|e| e.to_string())? {
        return Ok(None);
    }
    let _lock = lock_setup(data)?;
    recover_staged_solo_locked(data)?;
    contents(data)
}

fn exists(path: &Path) -> Result<bool, String> {
    Ok(path.try_exists().map_err(|e| e.to_string())? || path.is_symlink())
}

fn contents(data: &Path) -> Result<Option<Found>, String> {
    inspect(data, false)
}

fn inspect(data: &Path, peer_only: bool) -> Result<Option<Found>, String> {
    let peer = peer_dir(data);
    let older = data.join(OLDER);
    let staged = owc::moving::staged_dir(data);
    let existing = if exists(&peer)? {
        match Membership::load(&peer) {
            Ok((saved, key)) => Existing::Peer {
                network_id: saved.network.id(),
                peer: saved.peer.to_string(),
                name: if saved.solo {
                    "Solo mode".to_owned()
                } else {
                    network_label(saved.network.name.as_deref()).to_owned()
                },
                solo: saved.solo,
                removed: !saved.solo
                    && !exists(&peer.join(DELETING))?
                    && owc::is_removed_on_disk(&peer, saved.network.network_id(), &key),
            },
            Err(_) => Existing::Unreadable,
        }
    } else if !peer_only && exists(&older)? {
        Existing::Older
    } else {
        return Ok(None);
    };
    let older_folder = (!peer_only && exists(&older)?).then(|| older.clone());
    let mut archive = Archive::default();
    archive.walk(&peer);
    if !peer_only {
        archive.walk(&older);
        archive.walk(&staged);
    }
    Ok(Some(Found {
        existing,
        files: archive.files,
        bytes: archive.bytes,
        folder: archive.folder,
        older: older_folder,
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
    pub fn is_readable(&self) -> bool {
        matches!(self.existing, Existing::Peer { .. })
    }

    pub fn is_solo(&self) -> bool {
        matches!(self.existing, Existing::Peer { solo: true, .. })
    }

    pub fn is_removed(&self) -> bool {
        matches!(self.existing, Existing::Peer { removed: true, .. })
    }

    pub fn network_id(&self) -> Option<&str> {
        match &self.existing {
            Existing::Peer { network_id, .. } => Some(network_id.as_str()),
            _ => None,
        }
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
                removed: false,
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
            Existing::Peer {
                peer,
                solo,
                removed,
                ..
            } => {
                format!(
                    "peer {peer} solo={solo} removed={removed} older={}",
                    self.older.is_some()
                )
            }
        }
    }

    pub fn describe(&self) -> String {
        let mut what = match &self.existing {
            Existing::Older => "This folder has data from an older OWC version that this build can’t use.".to_owned(),
            Existing::Unreadable => "This folder has a peer this build can’t read. It is damaged or from an older build.".to_owned(),
            Existing::Peer { name, .. } => format!(
                "This computer’s peer is in {name}. Deleting it leaves {name} and removes this computer’s crawl list and saved views. If you haven’t yet, back up its fleet secret with `owc fleet backup <file>`."
            ),
        };
        if let Some(older) = self
            .older
            .as_ref()
            .filter(|_| self.existing != Existing::Older)
        {
            what.push_str(&format!(
                "\nThis also deletes the data from an older OWC version in {}.",
                older.display()
            ));
        }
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

    pub(super) async fn hand_over(
        &self,
        data: &Path,
        steps: bool,
        discard: bool,
        moving: bool,
    ) -> Result<Option<HandedOver>, String> {
        check_unchanged(data, self)?;
        let folder = peer_dir(data);
        let files = self.folder.as_deref().unwrap_or(&folder);
        let kept = |error: String| {
            format!(
                "{error} The files are in {}. Nothing was deleted. Add --discard only if you want to delete them anyway.",
                files.display()
            )
        };
        let Existing::Peer { peer, removed, .. } = &self.existing else {
            if discard {
                return Ok(None);
            }
            return Err(kept(
                "OWC cannot read this peer to hand over its pages.".into(),
            ));
        };
        if *removed {
            if discard || self.files == 0 {
                return Ok(None);
            }
            let message = format!(
                "This peer was removed from its network and cannot hand over its pages. {} standard WARC {} ({}) are stored in {}. Run `owc join` or `owc network create --solo` to keep the pages your fleet fetched.",
                self.files,
                if self.files == 1 { "file" } else { "files" },
                format_bytes(self.bytes),
                files.display()
            );
            if !steps && io::stdin().is_terminal() && io::stderr().is_terminal() {
                write_stderr(&message);
                return match super::setup::ask_select(
                    "What would you like to do?",
                    vec!["Cancel", "Delete anyway"],
                    &Theme::for_stderr(),
                )? {
                    1 => Ok(None),
                    _ => Err("Nothing was deleted.".into()),
                };
            }
            return Err(format!(
                "{message} Nothing was deleted. Add --discard only if you want to delete them anyway."
            ));
        }
        if folder.is_symlink() {
            return Err(format!(
                "{} is a symbolic link. Nothing was deleted.",
                folder.display()
            ));
        }
        if !discard && !moving && (self.older.is_some() || exists(&owc::moving::staged_dir(data))?)
        {
            return Err(kept(
                "OWC cannot hand over older data or pages still moving between networks.".into(),
            ));
        }
        if LocalPeer::find(&folder).await.map_err(&kept)?.is_none()
            && let Err(e) = super::run_peer_start(data, super::Peers::Unwatched).await
        {
            if discard {
                return Ok(None);
            }
            return Err(kept(format!("OWC could not start this peer. {e}")));
        }
        check_unchanged(data, self)?;
        Remove::local(&folder, peer, files, steps, discard, moving)
            .await
            .map(Some)
    }

    pub fn json(&self) -> Value {
        let (kind, network, peer) = match &self.existing {
            Existing::Older => ("older", None, None),
            Existing::Unreadable => ("unreadable", None, None),
            Existing::Peer { name, peer, .. } => ("peer", Some(name), Some(peer)),
        };
        json!({
            "kind": kind,
            "network": network,
            "peerId": peer,
            "olderFolder": self.older,
            "archiveFiles": self.files,
            "archiveBytes": self.bytes,
            "archiveFolder": self.folder,
            "removed": self.is_removed(),
        })
    }
}

fn check_unchanged(data: &Path, reviewed: &Found) -> Result<(), String> {
    if contents(data)?.map(|now| now.key()) != Some(reviewed.key()) {
        return Err(CHANGED.into());
    }
    Ok(())
}

pub async fn stop(data: &Path, data_flag: Option<&Path>) -> Result<Option<String>, String> {
    let folder = peer_dir(data);
    let Some(peer) = LocalPeer::find(&folder).await? else {
        if owc_control::service::is_active(data) {
            owc_control::service::disable_and_stop(data)?;
            if exists(&folder)? {
                lock_stopped(&folder).await?;
            }
            return Ok(Some("peer stopped".to_owned()));
        }
        let _ = owc_control::service::disable_and_stop(data);
        return Err(owc::format::format_client_error(
            ClientError::NotRunning(socket_path(&folder)),
            data_flag,
        ));
    };
    peer.stop().await?;
    lock_stopped(&folder).await?;
    owc_control::service::disable_and_stop(data)?;
    Ok(Some("peer stopped".to_owned()))
}

pub async fn wait_stopped(peer: &Path) -> Result<(), String> {
    lock_stopped(peer).await.map(|_| ())
}

pub async fn stop_and_lock(data: &Path, reviewed: &Found) -> Result<Option<File>, String> {
    check_unchanged(data, reviewed)?;
    let peer = peer_dir(data);
    let kept = |e| format!("{e}. Nothing was deleted");
    check_deletion(&peer)?;
    let running = LocalPeer::find(&peer).await.map_err(kept)?;
    if let Some(running) = running {
        running.stop().await.map_err(kept)?;
        owc_control::service::stop_for_update(data).map_err(kept)?;
    }
    let lock = if exists(&peer)? {
        Some(lock_stopped(&peer).await.map_err(kept)?)
    } else {
        None
    };
    check_deletion(&peer)?;
    check_unchanged(data, reviewed)?;
    Ok(lock)
}

pub(super) async fn lock_handed_over(
    data: &Path,
    found: &Found,
    done: &mut HandedOver,
) -> Result<(File, bool), String> {
    check_unchanged(data, found)?;
    let announced = done.delete_now().await?;
    let lock = lock_stopped(&peer_dir(data)).await?;
    check_unchanged(data, found)?;
    Ok((lock, announced))
}

fn lock_older(data: &Path) -> Result<Vec<File>, String> {
    let older = data.join(OLDER);
    if !exists(&older)? {
        return Ok(Vec::new());
    }
    let mut locks = Vec::new();
    for entry in fs::read_dir(&older).map_err(|e| format!("{}: {e}", older.display()))? {
        let path = entry.map_err(|e| e.to_string())?.path().join("lock");
        let lock = match OpenOptions::new().read(true).write(true).open(&path) {
            Ok(lock) => lock,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                continue;
            }
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        lock.try_lock().map_err(|e| {
            format!(
                "an older peer is still using {}; stop it with the version that started it. Nothing was deleted: {e}",
                path.display()
            )
        })?;
        locks.push(lock);
    }
    Ok(locks)
}

fn install_trash_prefix(has_handover: bool, has_stage: bool) -> &'static str {
    if has_handover && !has_stage {
        STAGE_PREFIX
    } else {
        ".owc-deleting"
    }
}

pub async fn install(
    data: &Path,
    reviewed: Option<&Found>,
    stage: Option<TempDir>,
    set_aside: bool,
    handover: Option<&mut HandedOver>,
) -> Result<bool, String> {
    let peer = peer_dir(data);
    if peer.is_symlink() {
        return Err(format!(
            "{} is a symbolic link; move the peer it points to. Nothing was deleted",
            peer.display()
        ));
    }
    let _older = lock_older(data)?;
    let trash = tempfile::Builder::new()
        .prefix(install_trash_prefix(handover.is_some(), stage.is_some()))
        .tempdir_in(data)
        .map_err(|e| e.to_string())?;
    let (_lock, announced) = match reviewed {
        Some(found) if let Some(done) = handover => {
            let (lock, announced) = lock_handed_over(data, found, done).await?;
            let Existing::Peer { peer: id, .. } = &found.existing else {
                return Err(CHANGED.into());
            };
            check_marker(&peer, id)?;
            (Some(lock), announced)
        }
        Some(found) => (
            stop_and_lock(data, found).await?,
            set_aside || found.is_solo() || found.is_removed(),
        ),
        None if contents(data)?.is_some() => return Err(CHANGED.into()),
        None => (None, true),
    };
    #[cfg(not(unix))]
    drop((_lock, _older));
    swap_folders(
        data,
        &peer,
        trash,
        stage,
        set_aside,
        #[cfg(not(unix))]
        &mut rename_dir,
    )?;
    Ok(announced)
}

fn swap_folders(
    data: &Path,
    peer: &Path,
    trash: TempDir,
    stage: Option<TempDir>,
    set_aside: bool,
    #[cfg(not(unix))] rename: &mut impl FnMut(&Path, &Path) -> io::Result<()>,
) -> Result<(), String> {
    #[cfg(unix)]
    let replacing = exists(peer)?;
    let mut names = vec![owc::moving::STAGED_DIR, OLDER];
    if stage.is_none() || cfg!(not(unix)) {
        names.insert(1, "peer");
    }
    let mut moved = Vec::new();
    let change = || -> Result<(), String> {
        for name in names {
            let from = data.join(name);
            if exists(&from)? {
                #[cfg(unix)]
                let result = rename_dir(&from, &trash.path().join(name));
                #[cfg(not(unix))]
                let result = rename(&from, &trash.path().join(name));
                result.map_err(|e| format!("{}: {e}", from.display()))?;
                moved.push(name);
            }
        }
        if let Some(stage) = &stage {
            #[cfg(unix)]
            {
                let flags = if replacing {
                    RenameFlags::EXCHANGE
                } else {
                    RenameFlags::NOREPLACE
                };
                renameat_with(CWD, stage.path(), CWD, peer, flags)
                    .map_err(|e| format!("could not install the new peer: {e}"))?;
            }
            #[cfg(not(unix))]
            {
                if exists(peer)? {
                    return Err("could not install the new peer: already exists".to_owned());
                }
                rename(stage.path(), peer)
                    .map_err(|e| format!("could not install the new peer: {e}"))?;
            }
        }
        Ok(())
    };
    if let Err(error) = change() {
        for name in moved.into_iter().rev() {
            #[cfg(unix)]
            let result = rename_dir(&trash.path().join(name), &data.join(name));
            #[cfg(not(unix))]
            let result = rename(&trash.path().join(name), &data.join(name));
            if let Err(e) = result {
                return Err(format!(
                    "{error}. Nothing was deleted, but {} is now in {}: {e}",
                    data.join(name).display(),
                    trash.keep().display()
                ));
            }
        }
        return Err(format!("{error}. Nothing was deleted"));
    }
    owc_store::sync_dir(data).map_err(|e| format!("check `owc status` before continuing: {e}"))?;
    if set_aside {
        #[cfg(unix)]
        let old_peer = stage.map(TempDir::keep).filter(|_| replacing);
        #[cfg(not(unix))]
        let old_peer = {
            let _ = stage.map(TempDir::keep);
            None
        };
        return keep_older(data, trash.keep(), old_peer);
    }
    let unfinished = |e| format!("could not finish deleting the old data; check `owc status`: {e}");
    trash.close().map_err(unfinished)?;
    #[cfg(unix)]
    match stage {
        Some(stage) if replacing => stage.close().map_err(unfinished),
        Some(stage) => {
            let _ = stage.keep();
            Ok(())
        }
        None => Ok(()),
    }?;
    #[cfg(not(unix))]
    if let Some(stage) = stage {
        let _ = stage.keep();
    }
    Ok(())
}

fn keep_older(data: &Path, moved: PathBuf, peer: Option<PathBuf>) -> Result<(), String> {
    let folder = (1..)
        .map(|n| match n {
            1 => data.join(SET_ASIDE),
            _ => data.join(format!("{SET_ASIDE}-{n}")),
        })
        .find(|folder| !folder.exists() && !folder.is_symlink())
        .unwrap();
    let unfinished = |e: io::Error| format!("the older data is still in {}: {e}", data.display());
    rename_dir(&moved, &folder).map_err(unfinished)?;
    if let Some(peer) = peer {
        rename_dir(&peer, &folder.join("peer")).map_err(unfinished)?;
    }
    write_stderr(&format!(
        "Older data that OWC can’t read is kept in {}.",
        folder.display()
    ));
    Ok(())
}

pub async fn finish_deletion(
    data: &Path,
    id: &str,
    discard: bool,
) -> Result<Option<String>, String> {
    let _setup = lock_setup(data)?;
    let peer = peer_dir(data);
    if peer.is_symlink() {
        return Err(CHANGED.into());
    }
    let lock = if discard {
        if exists(&data.join(OLDER))? || exists(&owc::moving::staged_dir(data))? {
            return Err(CHANGED.into());
        }
        let lock = open_lock(&peer)?;
        lock.try_lock()
            .map_err(|_| "The peer is running. Nothing was deleted.")?;
        lock
    } else {
        if !exists(&peer.join(DELETING))? {
            return Err("The peer did not confirm its deletion.".into());
        }
        lock_stopped(&peer).await?
    };
    let (saved, _) = Membership::load(&peer).map_err(|_| UNREADABLE)?;
    if saved.peer.to_string() != id {
        return Err(CHANGED.into());
    }
    if discard {
        check_deletion(&peer)?;
    } else {
        check_marker(&peer, id)?;
    }
    #[cfg(not(unix))]
    drop(lock);
    delete_folder(data, &peer)?;
    #[cfg(unix)]
    drop(lock);
    owc_control::service::remove(data)?;
    Ok(None)
}

pub async fn delete(
    data: &Path,
    review: bool,
    reviewed: Option<String>,
    yes: bool,
    discard: bool,
) -> Result<Option<String>, String> {
    let peer = peer_dir(data);
    let marked = exists(&peer.join(DELETING))?;
    let (_marked_setup, marked_lock) = if marked {
        let setup = lock_setup(data)?;
        if peer.is_symlink() {
            return Err("Cannot finish deleting a peer through a symbolic link.".into());
        }
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .open(peer.join("lock"))
            .map_err(|e| e.to_string())?;
        lock.try_lock()
            .map_err(|_| "This peer is still stopping. Try again when it has stopped.")?;
        (Some(setup), Some(lock))
    } else {
        (None, None)
    };
    let existing = if marked || review {
        inspect(data, marked)?
    } else {
        found(data)?
    };
    let Some(existing) = existing else {
        return if review {
            Ok(Some("null".into()))
        } else {
            Err("there is no peer in this data folder".into())
        };
    };
    let mut key = existing.key();
    let marked_peer = match (&existing.existing, marked) {
        (Existing::Peer { peer: id, .. }, true) => {
            check_marker(&peer, id)?;
            key.push_str(&format!(" deleting {} {}", existing.files, existing.bytes));
            Some(id)
        }
        (_, true) => return Err(UNREADABLE.into()),
        (_, false) => None,
    };
    let interrupted =
        marked.then(|| format!("{}\n{}", interrupted_deletion(&peer), existing.describe()));
    let fingerprint = blake3::hash(key.as_bytes()).to_string();
    if review {
        let mut result = existing.json();
        result["peerFolder"] = json!(peer);
        result["moving"] = json!(owc::moving::staged_dir(data).exists());
        result["fingerprint"] = json!(fingerprint);
        result["interrupted"] = json!(interrupted);
        return Ok(Some(result.to_string()));
    }
    let steps = reviewed.is_some();
    if let Some(previous) = reviewed {
        if previous != fingerprint {
            return Err(CHANGED.into());
        }
    } else {
        let theme = Theme::for_stderr();
        write_stderr(&theme.warn(interrupted.unwrap_or_else(|| existing.describe())));
        if !yes && (!io::stdin().is_terminal() || !io::stderr().is_terminal()) {
            return Err("confirm in a terminal; nothing was deleted".into());
        }
        let question = if marked {
            "Finish deleting this peer?"
        } else {
            "Delete this peer?"
        };
        if !yes && !super::setup::ask_confirm(question, &theme)? {
            return Err("nothing was deleted".into());
        }
    }
    if let Some(id) = marked_peer {
        if inspect(data, true)?.as_ref() != Some(&existing) {
            return Err(CHANGED.into());
        }
        check_marker(&peer, id)?;
        #[cfg(not(unix))]
        drop(marked_lock);
        delete_folder(data, &peer)?;
        #[cfg(unix)]
        drop(marked_lock);
        owc_control::service::remove(data)?;
    } else {
        let mut handover = existing.hand_over(data, steps, discard, false).await?;
        let _setup_lock = lock_setup(data)?;
        if steps {
            owc::display::write_stdout(&json!({ "step": "resetting" }).to_string());
        }
        let announced = install(data, Some(&existing), None, false, handover.as_mut()).await?;
        finish_handover(handover, announced, steps);
        owc_control::service::remove(data)?;
    }
    Ok(Some(if steps {
        json!({"deleted": true}).to_string()
    } else {
        "peer deleted".to_owned()
    }))
}

fn open_lock(peer: &Path) -> Result<File, String> {
    let path = peer.join("lock");
    let mut options = OpenOptions::new();
    options.create(true).truncate(false).write(true);
    #[cfg(unix)]
    options.mode(0o600);
    options
        .open(&path)
        .map_err(|e| format!("{}: {e}", path.display()))
}

async fn lock_stopped(peer: &Path) -> Result<File, String> {
    let lock = open_lock(peer)?;
    let deadline = Instant::now() + STOP_TIMEOUT;
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(lock),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                sleep(Duration::from_millis(100)).await;
            }
            Err(TryLockError::WouldBlock) => {
                return Err("the peer is still using its data".into());
            }
            Err(TryLockError::Error(e)) => {
                return Err(format!("{}: {e}", peer.join("lock").display()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_tempdir() -> TempDir {
        #[cfg(unix)]
        {
            tempfile::tempdir_in("/tmp").unwrap()
        }
        #[cfg(not(unix))]
        {
            tempfile::tempdir().unwrap()
        }
    }

    #[test]
    fn older_data_is_found_with_its_archive_and_deleted_without_touching_other_files() {
        let data = test_tempdir();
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
        let changed = runtime
            .block_on(install(data.path(), Some(&found), None, false, None))
            .unwrap_err();
        assert!(changed.contains("changed since the review"), "{changed}");
        fs::remove_file(segments.join("1/z.warc.gz")).unwrap();
        runtime
            .block_on(install(data.path(), Some(&found), None, false, None))
            .unwrap();
        let left: Vec<_> = fs::read_dir(data.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .filter(|name| cfg!(unix) || name != ".setup.lock")
            .collect();
        assert_eq!(left, ["notes.txt"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_locked_store_is_not_deleted() {
        let data = test_tempdir();
        let peer = peer_dir(data.path());
        fs::create_dir_all(&peer).unwrap();
        let held = File::create(peer.join("lock")).unwrap();
        held.lock().unwrap();
        let found = found(data.path()).unwrap().unwrap();
        let refused = install(data.path(), Some(&found), None, false, None)
            .await
            .unwrap_err();
        assert!(refused.contains("still using"), "{refused}");
        assert!(peer.join("lock").exists());
    }

    #[test]
    fn a_damaged_peer_is_unreadable_not_older() {
        let data = test_tempdir();
        fs::create_dir_all(data.path().join("peer")).unwrap();
        fs::create_dir_all(data.path().join("networks")).unwrap();
        let found = found(data.path()).unwrap().unwrap();
        assert_eq!(found.existing, Existing::Unreadable);
        assert!(found.describe().contains("no captures"));
    }

    #[tokio::test]
    async fn a_running_older_collection_or_a_linked_peer_is_not_deleted() {
        let data = test_tempdir();
        let peer = peer_dir(data.path());
        let older = data.path().join("networks");
        fs::create_dir_all(&peer).unwrap();
        fs::create_dir_all(older.join("old")).unwrap();
        let held = File::create(older.join("old/lock")).unwrap();
        held.lock().unwrap();
        let reviewed = found(data.path()).unwrap().unwrap();
        assert!(reviewed.describe().contains(older.to_str().unwrap()));
        let busy = install(data.path(), Some(&reviewed), None, false, None)
            .await
            .unwrap_err();
        assert!(busy.contains("an older peer is still using"), "{busy}");
        assert!(peer.exists() && older.exists());
        drop(held);

        #[cfg(unix)]
        {
            let real = data.path().join("elsewhere");
            fs::rename(&peer, &real).unwrap();
            std::os::unix::fs::symlink(&real, &peer).unwrap();
            let reviewed = found(data.path()).unwrap().unwrap();
            let linked = install(data.path(), Some(&reviewed), None, false, None)
                .await
                .unwrap_err();
            assert!(linked.contains("symbolic link"), "{linked}");
            assert!(peer.is_symlink() && older.exists());
        }
    }

    #[tokio::test]
    async fn a_new_peer_never_replaces_data_that_was_not_reviewed() {
        let data = test_tempdir();
        let peer = peer_dir(data.path());
        fs::create_dir(&peer).unwrap();
        fs::write(peer.join("private"), b"keep").unwrap();
        let stage = tempfile::tempdir_in(data.path()).unwrap();
        let refused = install(data.path(), None, Some(stage), false, None)
            .await
            .unwrap_err();
        assert_eq!(refused, CHANGED);
        assert_eq!(fs::read(peer.join("private")).unwrap(), b"keep");
        assert_eq!(fs::read_dir(data.path()).unwrap().count(), 1);
    }

    #[test]
    fn recover_staged_solo_restores_previous_import_from_both_crash_windows() {
        let data = test_tempdir();
        let peer = peer_dir(data.path());
        let staged = owc::moving::staged_dir(data.path());
        fs::create_dir_all(&peer).unwrap();
        let network = owc::network::Network::new(Some("CrashNet".into())).unwrap();
        let saved = network.initialise(&peer).unwrap();
        let prev_dir = peer.join(owc::moving::PREVIOUS_DIR);
        fs::create_dir_all(&prev_dir).unwrap();
        fs::write(prev_dir.join("marker"), b"prev-data").unwrap();
        let manifest = owc::moving::MoveManifest {
            source_peer: saved.peer,
            source_network_id: saved.network.network_id(),
            source_fleet_id: Some(saved.fleet_id),
            target_peer: saved.peer,
            target_network_id: saved.network.network_id(),
            target_fleet_id: saved.fleet_id,
            total_captures: 0,
            imported_captures: 0,
        };
        owc::moving::write_manifest(&peer, &manifest).unwrap();

        assert!(recover_staged_solo_locked(data.path()).unwrap());
        assert!(peer.exists());
        assert!(!peer.join(owc::moving::PREVIOUS_DIR).exists());
        assert!(!peer.join("solo-import.json").exists());
        assert_eq!(fs::read(staged.join("marker")).unwrap(), b"prev-data");

        fs::rename(&staged, peer.join(owc::moving::PREVIOUS_DIR)).unwrap();
        owc::moving::write_manifest(&peer, &manifest).unwrap();
        fs::rename(&peer, &staged).unwrap();
        assert!(!peer.exists());

        assert!(recover_staged_solo_locked(data.path()).unwrap());
        assert!(peer.exists());
        assert!(!peer.join(owc::moving::PREVIOUS_DIR).exists());
        assert!(!peer.join("solo-import.json").exists());
        assert_eq!(fs::read(staged.join("marker")).unwrap(), b"prev-data");
    }

    #[tokio::test]
    async fn finishing_an_interrupted_deletion_removes_the_peer_after_releasing_its_lock() {
        let data = test_tempdir();
        let peer = peer_dir(data.path());
        fs::create_dir_all(&peer).unwrap();
        let saved = owc::network::Network::new(Some("DeleteNet".into()))
            .unwrap()
            .initialise(&peer)
            .unwrap();
        let _ = open_lock(&peer).unwrap();
        fs::write(peer.join(DELETING), saved.peer.to_string()).unwrap();

        let result = delete(data.path(), false, None, true, false).await.unwrap();
        assert_eq!(result.as_deref(), Some("peer deleted"));
        assert!(!peer.exists());

        let data2 = test_tempdir();
        let peer2 = peer_dir(data2.path());
        fs::create_dir_all(&peer2).unwrap();
        let saved2 = owc::network::Network::new(Some("FinishNet".into()))
            .unwrap()
            .initialise(&peer2)
            .unwrap();
        let _ = open_lock(&peer2).unwrap();
        fs::write(peer2.join(DELETING), saved2.peer.to_string()).unwrap();

        finish_deletion(data2.path(), &saved2.peer.to_string(), false)
            .await
            .unwrap();
        assert!(!peer2.exists());
    }

    #[tokio::test]
    async fn set_aside_install_preserves_old_peer_in_older_data() {
        let data = test_tempdir();
        let peer = peer_dir(data.path());
        fs::create_dir_all(&peer).unwrap();
        fs::write(peer.join("keep.txt"), b"old-data").unwrap();
        let reviewed = found(data.path()).unwrap().unwrap();
        let stage = tempfile::Builder::new()
            .prefix(STAGE_PREFIX)
            .tempdir_in(data.path())
            .unwrap();
        fs::write(stage.path().join("new.txt"), b"new-data").unwrap();

        install(data.path(), Some(&reviewed), Some(stage), true, None)
            .await
            .unwrap();
        assert_eq!(fs::read(peer.join("new.txt")).unwrap(), b"new-data");
        assert_eq!(
            fs::read(data.path().join(SET_ASIDE).join("peer").join("keep.txt")).unwrap(),
            b"old-data"
        );
    }

    #[cfg(not(unix))]
    #[test]
    fn failed_windows_swap_preserves_old_peer_on_rollback_and_rollback_failure() {
        let data = test_tempdir();
        let peer = peer_dir(data.path());
        fs::create_dir_all(&peer).unwrap();
        fs::write(peer.join("keep.txt"), b"important").unwrap();
        let trash = tempfile::Builder::new()
            .prefix(".owc-deleting")
            .tempdir_in(data.path())
            .unwrap();
        let stage = tempfile::Builder::new()
            .prefix(STAGE_PREFIX)
            .tempdir_in(data.path())
            .unwrap();
        let stage_path = stage.path().to_path_buf();
        let mut fail_stage = |from: &Path, to: &Path| {
            if from == stage_path {
                return Err(io::Error::from(io::ErrorKind::PermissionDenied));
            }
            fs::rename(from, to)
        };
        let err = swap_folders(
            data.path(),
            &peer,
            trash,
            Some(stage),
            true,
            &mut fail_stage,
        )
        .unwrap_err();
        assert!(err.contains("Nothing was deleted"), "{err}");
        assert_eq!(fs::read(peer.join("keep.txt")).unwrap(), b"important");

        let trash2 = tempfile::Builder::new()
            .prefix(install_trash_prefix(true, true))
            .tempdir_in(data.path())
            .unwrap();
        let trash2_path = trash2.path().to_path_buf();
        let stage2 = tempfile::Builder::new()
            .prefix(STAGE_PREFIX)
            .tempdir_in(data.path())
            .unwrap();
        let stage2_path = stage2.path().to_path_buf();
        let mut fail_both = |from: &Path, to: &Path| {
            if from == stage2_path || to == peer {
                return Err(io::Error::from(io::ErrorKind::PermissionDenied));
            }
            fs::rename(from, to)
        };
        let err2 = swap_folders(
            data.path(),
            &peer,
            trash2,
            Some(stage2),
            true,
            &mut fail_both,
        )
        .unwrap_err();
        assert!(err2.contains("is now in"), "{err2}");
        recover_staged_solo_locked(data.path()).unwrap();
        assert_eq!(
            fs::read(trash2_path.join("peer").join("keep.txt")).unwrap(),
            b"important"
        );
    }
}
