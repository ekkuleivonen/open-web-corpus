use super::{Crawl, Replication};
use crate::replication::{
    Hash, disk,
    protocol::{MAX_METADATA, blocking},
};
use anyhow::{Result, ensure};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering},
};
use tokio::sync::{Mutex, Notify, OwnedMutexGuard};

#[derive(Default)]
pub(in crate::replication) struct Store {
    locks: [Arc<Mutex<()>>; 32],
    pub(super) changed: Notify,
    pub(super) dirty: std::sync::Mutex<std::collections::BTreeSet<(String, String)>>,
}

fn key(site: &str, name: &str) -> Hash {
    Hash::new(serde_json::to_vec(&(site, name)).unwrap())
}

fn filename(site: &str, name: &str) -> String {
    format!("{}.v1.json", key(site, name))
}

fn path(dir: &Path, site: &str, name: &str) -> PathBuf {
    dir.join("dispatch").join(filename(site, name))
}

fn read(file: &Path) -> Result<Crawl> {
    let state: Crawl = serde_json::from_slice(&fs::read(file)?)?;
    let site = state.validate()?;
    ensure!(
        state.revision > 0
            && file.file_name().unwrap() == filename(&site, &state.want.name).as_str(),
        "wrong dispatch file"
    );
    Ok(state)
}

pub(in crate::replication) fn inventory(
    dir: &Path,
    recover: bool,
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
                let state = read(&file)?;
                total += entry.metadata()?.len();
                keys.push((state.want.site()?, state.want.name));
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
        blocking(move || {
            if file.try_exists()? {
                read(&file).map(Some)
            } else {
                Ok(None)
            }
        })
        .await?
    }

    pub(in crate::replication) async fn dispatch_keys(&self) -> Result<Vec<(String, String)>> {
        let dir = self.dir.clone();
        Ok(blocking(move || inventory(&dir, false)).await??.1)
    }

    pub(super) async fn store_dispatch(
        &self,
        state: &Crawl,
        guard: OwnedMutexGuard<()>,
        ranks: &[iroh::EndpointId],
        downstream: &[iroh::EndpointId],
    ) -> Result<()> {
        let site = state.validate()?;
        let file = path(&self.dir, &site, &state.want.name);
        let bytes = serde_json::to_vec(state)?;
        ensure!(
            bytes.len() + 128 <= MAX_METADATA,
            "dispatch checkpoint too large"
        );
        let size = bytes.len() as u64;
        let space = self.reserve(size)?;
        ensure!(space.fits_capture(&self.settings));
        let dir = self.dir.join("dispatch");
        let staged = blocking(move || disk::stage(&dir, &bytes)).await??;
        if !downstream.is_empty() {
            self.pass_dispatch(state, downstream).await?;
        }
        ensure!(
            self.keep.dispatch_holders(&site) == ranks,
            "dispatcher ranking changed"
        );
        let used = self.used.clone();
        blocking(move || {
            let _guard = guard;
            let old = if file.try_exists()? {
                file.metadata()?.len()
            } else {
                0
            };
            staged.persist(&file)?;
            space.commit(size);
            used.fetch_sub(old, Ordering::Relaxed);
            File::open(file.parent().unwrap())?.sync_all()?;
            anyhow::Ok(())
        })
        .await??;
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
