use super::{Crawl, Replication};
use crate::replication::{Hash, Reservation, disk, protocol::blocking};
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
pub(in crate::replication) struct Store {
    locks: [Arc<Mutex<()>>; 32],
    pub(in crate::replication) active: std::sync::Mutex<BTreeMap<Key, Option<Confirmation>>>,
    pub(in crate::replication) activity: std::sync::Mutex<BTreeMap<Key, super::Activity>>,
    pub(super) unfinished: std::sync::Mutex<BTreeSet<Key>>,
    pub(super) changed: Notify,
    pub(super) dirty: std::sync::Mutex<BTreeSet<Key>>,
}

impl Store {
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

pub(in crate::replication) fn inventory(
    dir: &Path,
    recover: bool,
    network: [u8; 32],
) -> Result<(u64, Vec<(String, String)>)> {
    let mut total = 0;
    let mut keys = Vec::new();
    let dir = dir.join("dispatch");
    if dir.try_exists()? {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let file = entry.path();
            if entry.file_name().as_encoded_bytes().starts_with(b".tmp") {
                if recover {
                    fs::remove_file(file)?;
                }
            } else if file.extension().is_some_and(|ext| ext == "json") {
                let state = read(&file, network)?;
                total += entry.metadata()?.len();
                keys.push((state.crawl.site()?, state.crawl.name));
            }
        }
    }
    Ok((total, keys))
}

impl Replication {
    pub(super) async fn dispatch_lock(&self, site: &str, name: &str) -> OwnedMutexGuard<()> {
        let locks = &self.dispatch.locks;
        locks[key(site, name).as_bytes()[0] as usize % locks.len()]
            .clone()
            .lock_owned()
            .await
    }

    pub(in crate::replication) async fn local_dispatch(
        &self,
        site: &str,
        name: &str,
    ) -> Result<Option<Crawl>> {
        let file = path(&self.dir, site, name);
        let network = self.fleets.own.binding.network_id;
        blocking(move || {
            if file.try_exists()? {
                read(&file, network).map(Some)
            } else {
                Ok(None)
            }
        })
        .await?
    }

    pub(in crate::replication) async fn dispatch_keys(&self) -> Result<Vec<(String, String)>> {
        let dir = self.dir.clone();
        let network = self.fleets.own.binding.network_id;
        Ok(blocking(move || inventory(&dir, false, network)).await??.1)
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
        let used = self.used.clone();
        blocking(move || {
            let _guard = guard;
            let old = if file.try_exists()? {
                file.metadata()?.len()
            } else {
                0
            };
            {
                let board = view.borrow();
                ensure!(board.dispatchers(&target) == ranks, super::RankingChanged);
                staged.persist(&file)?;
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
