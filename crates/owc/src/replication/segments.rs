use super::{Replication, Reply, Request, disk, fleet::Fleets, keep, protocol::blocking};
use anyhow::{Context, Result, bail, ensure};
use futures::{StreamExt, stream};
use iroh::{EndpointId, SecretKey, Signature};
use owc_ranking::{is_valid_segment_count, split_segment_key};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, io, path::Path, sync::atomic::Ordering};

#[derive(Clone, Serialize, Deserialize)]
pub(super) enum Action {
    Read,
    Raise(u32),
    Copy(SegmentRecord),
    Handover(SegmentRecord),
}

#[derive(Debug)]
pub(super) struct HandoverRefused;

impl std::fmt::Display for HandoverRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("segment count handover refused")
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct SegmentRecord {
    pub(super) count: u32,
    witnesses: Vec<SegmentWitness>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct SegmentWitness {
    peer: EndpointId,
    signature: Signature,
}

pub(super) enum Stored {
    Missing,
    Valid(SegmentRecord),
    Corrupt,
}

impl SegmentRecord {
    pub(super) fn new(count: u32) -> Self {
        Self {
            count,
            witnesses: Vec::new(),
        }
    }

    fn message(&self, fleets: &Fleets, site: &str) -> Vec<u8> {
        [
            b"owc:piece-count\0".as_slice(),
            &fleets.own.binding.network_id,
            site.as_bytes(),
            &self.count.to_be_bytes(),
        ]
        .concat()
    }

    fn signed_by(&self, id: EndpointId) -> bool {
        self.witnesses.iter().any(|w| w.peer == id)
    }

    fn verify(&self, fleets: &Fleets, site: &str) -> Result<()> {
        ensure!(is_valid_segment_count(self.count) && (1..=3).contains(&self.witnesses.len()));
        let message = self.message(fleets, site);
        for (i, w) in self.witnesses.iter().enumerate() {
            ensure!(!self.witnesses[..i].iter().any(|other| other.peer == w.peer));
            ensure!(fleets.fleet_id(w.peer).is_some());
            w.peer.verify(&message, &w.signature)?;
        }
        Ok(())
    }

    fn prune(&mut self, fleets: &Fleets) {
        self.witnesses.retain(|w| !fleets.removed(w.peer));
    }

    pub(super) fn sign(
        &mut self,
        fleets: &Fleets,
        site: &str,
        key: &SecretKey,
        ranks: &[EndpointId],
    ) {
        self.prune(fleets);
        if !self.signed_by(key.public()) {
            self.witnesses.push(SegmentWitness {
                peer: key.public(),
                signature: key.sign(&self.message(fleets, site)),
            });
        }
        self.witnesses.sort_by_key(|w| {
            ranks
                .iter()
                .position(|&id| id == w.peer)
                .unwrap_or(usize::MAX)
        });
        self.witnesses.truncate(3);
    }
}

fn root(key: &str) -> Result<(&str, u32)> {
    let (site, segment) = split_segment_key(key).context("invalid segment key")?;
    ensure!(
        site.len() <= 253 && !site.contains(['\\', '\0']),
        "invalid site"
    );
    Ok((site, segment))
}

pub(super) fn stored(dir: &Path, fleets: &Fleets, site: &str) -> Stored {
    let path = dir.join("pieces").join(format!("-{site}"));
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Stored::Missing,
        Err(_) => return Stored::Corrupt,
    };
    match serde_json::from_slice::<SegmentRecord>(&bytes) {
        Ok(record) if record.verify(fleets, site).is_ok() && record.signed_by(fleets.own.peer) => {
            Stored::Valid(record)
        }
        _ => Stored::Corrupt,
    }
}

pub(super) fn local_count(dir: &Path, fleets: &Fleets, site: &str) -> Result<u32> {
    match stored(dir, fleets, site) {
        Stored::Missing => Ok(1),
        Stored::Valid(record) => Ok(record.count),
        Stored::Corrupt => bail!("corrupt segment count for {site}"),
    }
}

pub(super) fn inventory(dir: &Path) -> Result<BTreeMap<String, u64>> {
    let dir = dir.join("pieces");
    let mut sizes = BTreeMap::new();
    if dir.try_exists()? {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name();
            if let Some(site) = name.to_str().and_then(|name| name.strip_prefix('-')) {
                sizes.insert(site.to_owned(), entry.metadata()?.len());
            }
        }
    }
    Ok(sizes)
}

impl Replication {
    pub(super) async fn segment_count(&self, site: &str) -> Result<u32> {
        self.route_segments(site, Action::Read).await
    }

    pub(super) async fn raise_segment_count(&self, site: &str, min_count: u32) -> Result<u32> {
        ensure!(
            is_valid_segment_count(min_count),
            "segment count must be a power of two"
        );
        self.route_segments(site, Action::Raise(min_count)).await
    }

    async fn route_segments(&self, key: &str, action: Action) -> Result<u32> {
        let (site, _) = root(key)?;
        let own = self.endpoint.id();
        for id in self.keep.archivers(site) {
            let result = if id == own {
                self.receive_segments(own, key, action.clone()).await
            } else {
                self.ask_segments(id, key, action.clone()).await
            };
            if let Ok(record) = result {
                return Ok(record.count);
            }
        }
        bail!("no root archiver confirmed the segment count for {site}")
    }

    async fn ask_segments(
        &self,
        id: EndpointId,
        key: &str,
        action: Action,
    ) -> Result<SegmentRecord> {
        let min = match &action {
            Action::Read => 1,
            Action::Raise(n) => *n,
            Action::Copy(record) | Action::Handover(record) => record.count,
        };
        let raise = matches!(action, Action::Raise(_));
        let request = Request::Segments(key.to_owned(), action);
        let mut record = match self.ask(self.address(id).await, request).await? {
            Reply::Segments(record) => record,
            Reply::Refused => bail!(HandoverRefused),
            _ => bail!("unexpected segment count reply"),
        };
        ensure!(!self.fleets.removed(id));
        if record.count != 1 || !record.witnesses.is_empty() {
            record.verify(&self.fleets, root(key)?.0)?;
            record.prune(&self.fleets);
            ensure!(record.signed_by(id));
        }
        ensure!(record.count >= min && (!raise || record.witnesses.len() >= 2));
        Ok(record)
    }

    async fn load_segments(&self, site: &str) -> Result<Stored> {
        let dir = self.dir.clone();
        let fleets = self.fleets.clone();
        let site = site.to_owned();
        Ok(blocking(move || stored(&dir, &fleets, &site)).await?)
    }

    async fn save_segments(
        &self,
        site: &str,
        ranks: &[EndpointId],
        mut record: SegmentRecord,
        authorise: impl FnOnce(&keep::View, &Stored) -> Result<()> + Send + 'static,
    ) -> Result<SegmentRecord> {
        let view = self.keep.board_view();
        let lock = self.segment_writes.clone();
        let settings = self.settings.clone();
        let used = self.used.clone();
        let dir = self.dir.clone();
        let fleets = self.fleets.clone();
        let secret = self.endpoint.secret_key().clone();
        let site = site.to_owned();
        let ranks = ranks.to_vec();
        blocking(move || {
            let mut sizes = lock.lock().unwrap();
            let board = view.borrow();
            ensure!(keep::holders(&board, &site) == ranks);
            ensure!(!fleets.removed(fleets.own.peer));
            let current = stored(&dir, &fleets, &site);
            authorise(&board, &current)?;
            if let Stored::Valid(old) = &current {
                if old.count > record.count {
                    record = old.clone();
                } else if old.count == record.count {
                    for witness in &old.witnesses {
                        if !record.signed_by(witness.peer) {
                            record.witnesses.push(witness.clone());
                        }
                    }
                }
            }
            record.sign(&fleets, &site, &secret, &ranks);
            if matches!(current, Stored::Valid(old) if old == record) {
                return Ok(record);
            }
            let path = dir.join("pieces").join(format!("-{site}"));
            let size = serde_json::to_vec(&record)?.len() as u64;
            let space = disk::Reservation::new(&used, &settings, size)?;
            disk::save(&path, &record)?;
            space.commit(size);
            if let Some(old) = sizes.insert(site, size) {
                used.fetch_sub(old, Ordering::Relaxed);
            }
            Ok(record)
        })
        .await?
    }

    pub(super) async fn receive_segments(
        &self,
        sender: EndpointId,
        key: &str,
        action: Action,
    ) -> Result<SegmentRecord> {
        let (site, segment) = root(key)?;
        ensure!(!self.fleets.removed(sender));
        let own = self.endpoint.id();
        let ranks = self.keep.archivers(site);
        let rest = keep::after(&ranks, own).context("not a root archiver")?;
        let copy = matches!(action, Action::Copy(_));
        let handover = matches!(action, Action::Handover(_));
        let (incoming, multiple) = match action {
            Action::Read => {
                return match self.load_segments(site).await? {
                    Stored::Missing => Ok(SegmentRecord::new(1)),
                    Stored::Valid(record) => Ok(record),
                    Stored::Corrupt => bail!("corrupt segment count for {site}"),
                };
            }
            Action::Raise(min) => {
                ensure!(is_valid_segment_count(min));
                (SegmentRecord::new(min), false)
            }
            Action::Copy(mut record) | Action::Handover(mut record) => {
                ensure!(segment == 0);
                record.verify(&self.fleets, site)?;
                let durable = record.witnesses.len() >= 2;
                record.prune(&self.fleets);
                if copy {
                    ensure!(keep::downstream(&ranks, sender, own) && record.signed_by(sender));
                } else {
                    ensure!(record.count > 1);
                }
                let multiple = durable && !record.witnesses.is_empty();
                (record, multiple)
            }
        };
        let expected = ranks.clone();
        let key = key.to_owned();
        let signed = incoming.signed_by(sender);
        let record = self
            .save_segments(site, &ranks, incoming, move |board, current| {
                if handover {
                    if !multiple {
                        ensure!(
                            signed
                                && (expected.contains(&sender)
                                    || board.former_archivers(&key, &expected).contains(&sender)),
                            HandoverRefused
                        );
                        ensure!(!matches!(current, Stored::Corrupt));
                    }
                } else if !expected.contains(&sender) {
                    ensure!(
                        matches!(current, Stored::Valid(old) if segment < old.count)
                            && keep::holders(board, &key).contains(&sender),
                        "not an archiver of this site"
                    );
                }
                Ok(())
            })
            .await?;
        for &next in rest {
            if let Ok(saved) = self
                .ask_segments(next, site, Action::Copy(record.clone()))
                .await
            {
                let confirmed = self
                    .save_segments(site, &ranks, saved, |_, _| Ok(()))
                    .await?;
                ensure!(confirmed.witnesses.len() >= 2);
                return Ok(confirmed);
            }
        }
        ensure!(
            copy || handover,
            "only one archiver saved the segment count"
        );
        Ok(record)
    }

    pub(super) async fn split_sites(&self) -> Vec<String> {
        let lock = self.segment_writes.clone();
        blocking(move || lock.lock().unwrap().keys().cloned().collect())
            .await
            .unwrap_or_default()
    }

    async fn hand_over_segments(
        &self,
        site: &str,
        ranks: &[EndpointId],
        record: SegmentRecord,
    ) -> Result<()> {
        let mut all_refused = true;
        for &id in ranks {
            match self
                .ask_segments(id, site, Action::Handover(record.clone()))
                .await
            {
                Ok(_) => {
                    all_refused = false;
                    break;
                }
                Err(error) if error.is::<HandoverRefused>() => (),
                Err(_) => all_refused = false,
            }
        }
        if !all_refused || record.witnesses.len() >= 2 {
            for &id in ranks {
                ensure!(self.ask_segments(id, site, Action::Read).await?.count >= record.count);
            }
        }
        let lock = self.segment_writes.clone();
        let view = self.keep.board_view();
        let used = self.used.clone();
        let dir = self.dir.clone();
        let fleets = self.fleets.clone();
        let site = site.to_owned();
        let ranks = ranks.to_vec();
        blocking(move || {
            let mut sizes = lock.lock().unwrap();
            let board = view.borrow();
            ensure!(keep::holders(&board, &site) == ranks);
            ensure!(
                matches!(stored(&dir, &fleets, &site), Stored::Valid(local) if local == record)
            );
            fs::remove_file(dir.join("pieces").join(format!("-{site}")))?;
            if let Some(size) = sizes.remove(&site) {
                used.fetch_sub(size, Ordering::Relaxed);
            }
            Ok(())
        })
        .await?
    }

    pub(super) async fn repair_segments(&self, site: &str, only: Option<EndpointId>) {
        let ranks = self.keep.archivers(site);
        let own = self.endpoint.id();
        if ranks.is_empty()
            || only.is_some_and(|id| !ranks.contains(&id))
            || !matches!(root(site), Ok((_, 0)))
        {
            return;
        }
        let local = match self.load_segments(site).await {
            Ok(Stored::Valid(record)) if !ranks.contains(&own) => {
                let _ = self.hand_over_segments(site, &ranks, record).await;
                return;
            }
            Ok(Stored::Valid(record)) => record,
            Ok(Stored::Corrupt) if ranks.contains(&own) => {
                let mut best = None;
                for &id in &ranks {
                    if id != own
                        && let Ok(record) = self.ask_segments(id, site, Action::Read).await
                        && record.signed_by(id)
                        && best
                            .as_ref()
                            .is_none_or(|old: &SegmentRecord| old.count < record.count)
                    {
                        best = Some(record);
                    }
                }
                let Some(record) = best else { return };
                let Ok(saved) = self
                    .save_segments(site, &ranks, record, |_, _| Ok(()))
                    .await
                else {
                    return;
                };
                saved
            }
            _ => return,
        };
        if ranks.last() == Some(&own)
            && !local.witnesses.iter().any(|w| self.fleets.removed(w.peer))
            && self
                .segment_count(site)
                .await
                .is_ok_and(|n| n == local.count)
        {
            return;
        }
        let _ = self.raise_segment_count(site, local.count).await;
    }

    pub(super) async fn reconcile_segments(&self, only: Option<EndpointId>) {
        stream::iter(self.split_sites().await)
            .for_each_concurrent(
                8,
                |site| async move { self.repair_segments(&site, only).await },
            )
            .await;
    }
}
