use super::{Replication, Reply, Request, disk, keep, protocol::blocking};
use anyhow::{Context, Result, bail, ensure};
use futures::{StreamExt, stream};
use iroh::EndpointId;
use owc_ranking::{is_valid_piece_count, split_piece_key};
use serde::{Deserialize, Serialize};
use std::{fs, io, path::Path};

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) enum Action {
    Read,
    Raise(u32),
    Copy(u32),
}

fn root(key: &str) -> Result<(&str, u32)> {
    let (site, piece) = split_piece_key(key).context("invalid piece key")?;
    ensure!(
        site.len() <= 253 && !site.contains(['\\', '\0']),
        "invalid site"
    );
    Ok((site, piece))
}

fn stored(path: &Path) -> Result<u32> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(1),
        Err(error) => return Err(error.into()),
    };
    let count = serde_json::from_slice(&bytes)?;
    ensure!(is_valid_piece_count(count), "invalid saved piece count");
    Ok(count)
}

pub(super) fn inventory(dir: &Path) -> Result<(u64, Vec<String>)> {
    let dir = dir.join("pieces");
    let mut bytes = 0;
    let mut sites = Vec::new();
    if dir.try_exists()? {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name();
            if let Some(site) = name.to_str().and_then(|name| name.strip_prefix('-')) {
                bytes += entry.metadata()?.len();
                sites.push(site.to_owned());
            }
        }
    }
    Ok((bytes, sites))
}

impl Replication {
    pub(super) async fn piece_count(&self, site: &str) -> Result<u32> {
        self.route_pieces(site, Action::Read).await
    }

    pub(super) async fn raise_piece_count(&self, site: &str, min_count: u32) -> Result<u32> {
        ensure!(
            is_valid_piece_count(min_count),
            "piece count must be a power of two"
        );
        self.route_pieces(site, Action::Raise(min_count)).await
    }

    async fn route_pieces(&self, key: &str, action: Action) -> Result<u32> {
        let (site, _) = root(key)?;
        let own = self.endpoint.id();
        for id in self.keep.archive_holders(site) {
            let result = if id == own {
                self.receive_pieces(own, key, action).await
            } else {
                self.ask_pieces(id, key, action).await
            };
            if let Ok(count) = result {
                return Ok(count);
            }
        }
        bail!("no root archive holder confirmed the piece count for {site}")
    }

    async fn ask_pieces(&self, id: EndpointId, key: &str, action: Action) -> Result<u32> {
        let request = Request::Pieces(key.to_owned(), action);
        let Reply::Pieces(count) = self.ask(self.address(id).await, request).await? else {
            bail!("piece count refused");
        };
        ensure!(is_valid_piece_count(count));
        if let Action::Raise(min) | Action::Copy(min) = action {
            ensure!(count >= min);
        }
        Ok(count)
    }

    pub(super) async fn receive_pieces(
        &self,
        sender: EndpointId,
        key: &str,
        action: Action,
    ) -> Result<u32> {
        let (site, piece) = root(key)?;
        let own = self.endpoint.id();
        let ranks = self.keep.archive_holders(site);
        let rest = keep::after(&ranks, own).context("not a root archive holder")?;
        let path = self.dir.join("pieces").join(format!("-{site}"));
        let min = match action {
            Action::Read => return blocking(move || stored(&path)).await?,
            Action::Raise(min) | Action::Copy(min) => min,
        };
        ensure!(is_valid_piece_count(min));
        let copy = matches!(action, Action::Copy(_));
        if copy {
            ensure!(piece == 0 && keep::downstream(&ranks, sender, own));
        }
        let view = self.keep.board_view();
        let lock = self.piece_writes.clone();
        let settings = self.settings.clone();
        let used = self.used.clone();
        let key = key.to_owned();
        let expected = ranks.clone();
        let count = blocking(move || -> Result<u32> {
            let _guard = lock.lock().unwrap();
            let board = view.borrow();
            let (site, _) = root(&key)?;
            ensure!(keep::holders(&board, site) == expected);
            let current = stored(&path)?;
            ensure!(
                expected.contains(&sender)
                    || (piece < current && keep::holders(&board, &key).contains(&sender)),
                "not an archive holder of this site"
            );
            if min > current {
                let size = u64::from(min.ilog10() + 1);
                let old = if current == 1 {
                    0
                } else {
                    u64::from(current.ilog10() + 1)
                };
                let space = disk::Reservation::new(&used, &settings, size)?;
                disk::save(&path, &min)?;
                space.commit(size - old);
            }
            Ok(current.max(min))
        })
        .await??;
        for &next in rest {
            if self
                .ask_pieces(next, site, Action::Copy(count))
                .await
                .is_ok()
            {
                return Ok(count);
            }
        }
        ensure!(copy, "only one archive holder saved the piece count");
        Ok(count)
    }

    pub(super) async fn split_sites(&self) -> Vec<String> {
        let dir = self.dir.clone();
        match blocking(move || inventory(&dir)).await {
            Ok(Ok((_, sites))) => sites,
            _ => Vec::new(),
        }
    }

    pub(super) async fn repair_pieces(&self, site: &str, only: Option<EndpointId>) {
        let ranks = self.keep.archive_holders(site);
        let own = self.endpoint.id();
        if ranks.len() < 2 || !ranks.contains(&own) || only.is_some_and(|id| !ranks.contains(&id)) {
            return;
        }
        let Ok(count) = self.receive_pieces(own, site, Action::Read).await else {
            return;
        };
        if ranks.last() == Some(&own) && self.piece_count(site).await.is_ok_and(|n| n == count) {
            return;
        }
        let _ = self.raise_piece_count(site, count).await;
    }

    pub(super) async fn reconcile_pieces(&self, only: Option<EndpointId>) {
        stream::iter(self.split_sites().await)
            .for_each_concurrent(
                8,
                |site| async move { self.repair_pieces(&site, only).await },
            )
            .await;
    }
}
