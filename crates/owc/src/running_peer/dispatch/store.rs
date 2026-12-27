use super::{Crawl, RunningPeer};
use crate::running_peer::{Hash, Reservation, disk, protocol::blocking};
use anyhow::{Context, Result, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{BufReader, BufWriter},
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering},
};
use tempfile::NamedTempFile;
use tokio::sync::{Mutex, Notify, OwnedMutexGuard};

pub(super) const MAX_SNAPSHOT: u64 = 64 << 20;

pub(super) struct Staged {
    pub(super) file: NamedTempFile,
    space: Reservation,
    size: u64,
}

pub(super) fn decode(file: File, network: [u8; 32]) -> Result<Crawl> {
    ensure!(
        file.metadata()?.len() <= MAX_SNAPSHOT,
        "dispatch checkpoint too large"
    );
    verify(serde_json::from_reader(BufReader::new(file))?, network)
}

pub(super) fn verify(state: Crawl, network: [u8; 32]) -> Result<Crawl> {
    ensure!(state.revision > 0);
    let signature = state
        .signature
        .as_ref()
        .context("unsigned dispatch checkpoint")?;
    state.author.verify(&state.message(network)?, signature)?;
    Ok(state)
}

type Key = (String, String);
type Confirmation = tokio::sync::mpsc::OwnedPermit<owc_crawl::Update>;

#[derive(Default)]
pub(in crate::running_peer) struct Store {
    locks: [Arc<Mutex<()>>; 32],
    damaged: std::sync::Mutex<BTreeMap<PathBuf, disk::Stamp>>,
    pub(in crate::running_peer) active: std::sync::Mutex<BTreeMap<Key, Option<Confirmation>>>,
    pub(in crate::running_peer) activity: std::sync::Mutex<BTreeMap<Key, super::Activity>>,
    pub(super) unfinished: std::sync::Mutex<BTreeSet<Key>>,
    pub(super) changed: Notify,
    pub(super) dirty: std::sync::Mutex<BTreeSet<Key>>,
}

impl Store {
    fn lock(&self, site: &str, name: &str) -> &Arc<Mutex<()>> {
        &self.locks[key(site, name).as_bytes()[0] as usize % self.locks.len()]
    }

    #[cfg(test)]
    pub(in crate::running_peer) fn save_waits_for_lock(&self, site: &str, name: &str) -> bool {
        Arc::strong_count(self.lock(site, name)) > 2
    }

    pub(super) fn activity(&self, key: Key) -> super::Activity {
        self.activity
            .lock()
            .unwrap()
            .get(&key)
            .copied()
            .unwrap_or_default()
    }

    pub(super) fn track(&self, site: String, name: String, open: bool) {
        let mut keys = self.unfinished.lock().unwrap();
        if open {
            keys.insert((site, name));
        } else {
            keys.remove(&(site, name));
        }
    }
}

fn key(site: &str, name: &str) -> Hash {
    Hash::new(serde_json::to_vec(&(site, name)).unwrap())
}

fn filename(site: &str, name: &str) -> String {
    format!("{}.v1.json", key(site, name))
}

pub(super) fn path(dir: &Path, site: &str, name: &str) -> PathBuf {
    dir.join("dispatch").join(filename(site, name))
}

fn read(file: &Path, network: [u8; 32]) -> Result<Crawl> {
    let state = decode(File::open(file)?, network)?;
    let site = state.validate()?;
    ensure!(
        file.file_name().unwrap() == filename(&site, &state.crawl.name).as_str(),
        "wrong dispatch file"
    );
    Ok(state)
}

impl Store {
    pub(super) fn damaged(&self, path: &Path) -> bool {
        self.damaged
            .lock()
            .unwrap()
            .get(path)
            .is_some_and(|stamp| disk::Stamp::read(path).is_ok_and(|now| &now == stamp))
    }

    fn checkpoint(&self, path: &Path, network: [u8; 32]) -> Result<Option<Crawl>> {
        if !path.try_exists()? {
            return Ok(None);
        }
        let stamp = disk::Stamp::read(path)?;
        let state = read(path, network);
        let mut damaged = self.damaged.lock().unwrap();
        match state {
            Ok(state) => {
                damaged.remove(path);
                Ok(Some(state))
            }
            Err(error) => {
                if error.is::<std::io::Error>()
                    || error
                        .downcast_ref::<serde_json::Error>()
                        .is_some_and(|e| e.is_io())
                {
                    return Err(error);
                }
                if disk::Stamp::read(path).is_ok_and(|now| now == stamp) {
                    damaged.insert(path.into(), stamp);
                }
                Ok(None)
            }
        }
    }

    pub(in crate::running_peer) fn inventory(
        &self,
        dir: &Path,
        recover: bool,
        network: [u8; 32],
    ) -> Result<(u64, Vec<(String, String)>)> {
        let mut total = 0;
        let mut keys = Vec::new();
        let dir = dir.join("dispatch");
        if dir.try_exists()? {
            for entry in fs::read_dir(&dir).with_context(|| dir.display().to_string())? {
                let entry = entry?;
                let file = entry.path();
                if entry.file_name().as_encoded_bytes().starts_with(b".tmp") {
                    if recover {
                        fs::remove_file(file)?;
                    }
                } else if file.extension().is_some_and(|ext| ext == "json") {
                    if let Ok(Some(state)) = self.checkpoint(&file, network) {
                        keys.push((state.crawl.site()?, state.crawl.name));
                    }
                    total += entry.metadata().map_or(0, |meta| meta.len());
                } else if file.extension().is_some_and(|ext| ext == "damaged") {
                    total += entry.metadata().map_or(0, |meta| meta.len());
                }
            }
        }
        Ok((total, keys))
    }
}

impl RunningPeer {
    pub(crate) fn damaged_checkpoints(&self) -> Vec<(String, String)> {
        let mut damaged = self.dispatch.damaged.lock().unwrap();
        damaged.retain(|path, _| path.try_exists().unwrap_or(true));
        if damaged.is_empty() {
            return Vec::new();
        }
        let mut names = BTreeMap::new();
        for key in self.crawls.keys() {
            if let Some((site, name)) = key.split_once('/') {
                names.insert(path(&self.dir, site, name), key);
            }
        }
        damaged
            .keys()
            .map(|file| {
                (
                    names.remove(file).unwrap_or_default(),
                    file.display().to_string(),
                )
            })
            .collect()
    }

    pub(in crate::running_peer) async fn dispatch_lock(
        &self,
        site: &str,
        name: &str,
    ) -> OwnedMutexGuard<()> {
        self.dispatch.lock(site, name).clone().lock_owned().await
    }

    pub(in crate::running_peer) async fn local_dispatch(
        &self,
        site: &str,
        name: &str,
    ) -> Result<Option<Crawl>> {
        let file = path(&self.dir, site, name);
        let network = self.fleets.own.binding.network_id;
        let dispatch = self.dispatch.clone();
        blocking(move || dispatch.checkpoint(&file, network)).await?
    }

    pub(crate) async fn dispatch_keys(&self) -> Result<Vec<(String, String)>> {
        let dir = self.dir.clone();
        let network = self.fleets.own.binding.network_id;
        let dispatch = self.dispatch.clone();
        Ok(blocking(move || dispatch.inventory(&dir, false, network))
            .await??
            .1)
    }

    pub(super) async fn stage_dispatch(&self, size: u64) -> Result<Staged> {
        ensure!(
            (1..=MAX_SNAPSHOT).contains(&size),
            "invalid dispatch checkpoint size"
        );
        let space = self.reserve(size)?;
        ensure!(space.fits_capture(&self.settings));
        let dir = self.dir.join("dispatch");
        blocking(move || {
            disk::make_dir(&dir)?;
            Ok(Staged {
                file: NamedTempFile::new_in(dir)?,
                space,
                size,
            })
        })
        .await?
    }

    pub(super) async fn store_dispatch(
        &self,
        state: Crawl,
        guard: OwnedMutexGuard<()>,
        ranks: &[iroh::EndpointId],
    ) -> Result<Crawl> {
        let (snapshot, size) = blocking(move || {
            let size = state.footprint()?.0;
            anyhow::Ok((state, size))
        })
        .await??;
        let staged = self.stage_dispatch(size).await?;
        let (state, staged) = blocking(move || {
            let mut writer = BufWriter::new(staged.file.as_file());
            serde_json::to_writer(&mut writer, &snapshot)?;
            writer
                .into_inner()
                .map_err(|e| e.into_error())?
                .sync_all()?;
            anyhow::Ok((snapshot, staged))
        })
        .await??;
        self.publish_dispatch(&state, guard, ranks, staged).await?;
        Ok(state)
    }

    pub(super) async fn publish_dispatch(
        &self,
        state: &Crawl,
        guard: OwnedMutexGuard<()>,
        ranks: &[iroh::EndpointId],
        staged: Staged,
    ) -> Result<()> {
        let site = state.crawl.site()?;
        let file = path(&self.dir, &site, &state.crawl.name);
        let Staged {
            file: staged,
            space,
            size,
        } = staged;
        let view = self.keep.board_view();
        let ranks = ranks.to_vec();
        let target = site.clone();
        let dispatch = self.dispatch.clone();
        let used = self.used.clone();
        blocking(move || {
            let _guard = guard;
            let mut old = if file.try_exists()? {
                file.metadata()?.len()
            } else {
                0
            };
            {
                let board = view.borrow();
                ensure!(
                    board.all_dispatchers(&target) == ranks,
                    super::RankingChanged
                );
                if dispatch.damaged(&file) {
                    let kept = keep_damaged(&file)?;
                    tracing::warn!(path = %kept.display(), "kept a damaged crawl checkpoint");
                    old = 0;
                }
                staged.persist(&file)?;
                dispatch.damaged.lock().unwrap().remove(&file);
            }
            space.commit(size);
            used.fetch_sub(old, Ordering::Relaxed);
            File::open(file.parent().unwrap())?.sync_all()?;
            anyhow::Ok(())
        })
        .await??;
        self.dispatch
            .track(site.clone(), state.crawl.name.clone(), state.end.is_none());
        self.dispatch
            .dirty
            .lock()
            .unwrap()
            .insert((site, state.crawl.name.clone()));
        self.dispatch.changed.notify_one();
        Ok(())
    }

    pub(super) async fn remove_dispatch(
        &self,
        site: &str,
        name: &str,
        guard: OwnedMutexGuard<()>,
    ) -> Result<()> {
        let file = path(&self.dir, site, name);
        let used = self.used.clone();
        blocking(move || {
            let _guard = guard;
            let size = file.metadata()?.len();
            fs::remove_file(&file)?;
            used.fetch_sub(size, Ordering::Relaxed);
            File::open(file.parent().unwrap())?.sync_all()?;
            Ok(())
        })
        .await?
    }
}

fn keep_damaged(file: &Path) -> Result<PathBuf> {
    let kept = file.with_extension(format!("{:032x}.damaged", rand::random::<u128>()));
    fs::hard_link(file, &kept)?;
    File::open(file.parent().unwrap())?.sync_all()?;
    Ok(kept)
}

#[test]
fn interrupted_checkpoint_replacement_leaves_the_old_checkpoint_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("crawl.json");
    fs::write(&file, b"progress").unwrap();
    let kept = keep_damaged(&file).unwrap();
    assert_eq!(fs::read(&file).unwrap(), b"progress");
    assert_eq!(fs::read(kept).unwrap(), b"progress");
}
