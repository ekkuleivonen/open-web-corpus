use super::*;
use crate::replication::{LIVE_BYTES, protocol::MAX_METADATA};
use bytes::Bytes;
use iroh::endpoint::RecvStream;
use owc_ranking::{root_site, segment_of_address, split_segment_key};
use owc_store::Segment;

const LONGEST_WAIT: Duration = Duration::from_secs(10 * 60);

#[derive(Default)]
struct Waits(BTreeMap<String, (Instant, Duration)>);

impl Waits {
    fn waiting(&self, site: &str, now: Instant) -> bool {
        self.0.get(site).is_some_and(|(until, _)| now < *until)
    }

    fn failed(&mut self, site: &str, now: Instant) {
        let (until, wait) = self.0.entry(site.into()).or_insert((now, RETRY_OFFERS));
        *wait = LONGEST_WAIT.min(*wait * 2);
        *until = now + *wait;
    }
}

#[test]
fn a_failed_split_waits_longer_each_time() {
    let (mut waits, now) = (Waits::default(), Instant::now());
    let mut last = Duration::ZERO;
    for _ in 0..10 {
        waits.failed("a.test", now);
        let wait = waits.0["a.test"].1;
        assert!(wait > last || wait == LONGEST_WAIT);
        assert!(waits.waiting("a.test", now) && !waits.waiting("a.test", now + wait));
        last = wait;
    }
    assert_eq!(last, LONGEST_WAIT);
    assert!(!waits.waiting("b.test", now));
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(in crate::replication) struct Delivery {
    pub source: String,
    pub target: String,
    pub count: u32,
    pub file: ArchiveChunk,
}

impl Delivery {
    fn authorised(&self, board: &View, sender: EndpointId, own: EndpointId) -> bool {
        let Some((root, p)) = split_segment_key(&self.source) else {
            return false;
        };
        let Some((site, q)) = split_segment_key(&self.target) else {
            return false;
        };
        let ranks = holders(board, &self.target);
        root == site
            && q < self.count
            && ranks.contains(&own)
            && if p == q {
                downstream(&ranks, sender, own)
            } else {
                p < q
                    && q % (p + 1).next_power_of_two() == p
                    && (board.indexes(&self.source).contains(&sender)
                        || holders(board, &self.source).contains(&sender)
                        || board.has_files_for_others(sender))
            }
    }
}

impl Keep {
    pub(super) async fn splits(&self, peer: &Replication) {
        let own = peer.endpoint.id();
        let mut view = self.view.subscribe();
        let mut waits = Waits::default();
        loop {
            for site in self.announcements.split.next().await {
                if view.has_changed().unwrap_or(false) {
                    view.mark_unchanged();
                    waits = Waits::default();
                }
                if waits.waiting(&site, Instant::now()) {
                    continue;
                }
                if let Err(error) = peer.split_segment(&site).await {
                    if !self.archivers(&site).contains(&own) {
                        waits.failed(&site, Instant::now());
                    }
                    tracing::warn!(
                        %site,
                        error = format!("{error:#}"),
                        "keeping site until split confirmed"
                    );
                }
            }
        }
    }
}

impl Replication {
    fn split_scratch(&self) -> Result<tempfile::TempDir> {
        let dir = self.dir.join("split-inputs.tmp");
        std::fs::create_dir_all(&dir)?;
        Ok(tempfile::tempdir_in(dir)?)
    }

    fn announce_split(&self, site: &str) {
        self.keep
            .announcements
            .start_index
            .lock()
            .unwrap()
            .insert(site.into());
        self.keep.changed(site);
    }

    pub(in crate::replication) async fn split_segment(&self, site: &str) -> Result<()> {
        let own = self.endpoint.id();
        let board = self.keep.board();
        let ranks = holders(&board, site);
        let archives = ranks.contains(&own);
        if archives && ranks.len() == 1 {
            return Ok(());
        }
        let (root, p) = split_segment_key(site).context("invalid segment")?;
        let (bytes, compacted, open) = self.archive_writer()?.with_store(|s| {
            Ok::<_, io::Error>((
                if archives || !s.transient(site) {
                    s.sealed_chunk_bytes(site)?
                } else {
                    0
                },
                s.compacted_count(site)?,
                s.open_chunk(site).map_or(0, |f| f.end),
            ))
        })?;
        if bytes == 0 {
            return Ok(());
        }
        let large = archives && bytes >= self.policy.segment_archive_bytes.get();
        if archives && !large && p == 0 && !self.segment_writes.lock().unwrap().contains_key(root) {
            return Ok(());
        }
        let count = self.segment_count(root).await?;
        ensure!(count > p && count >= compacted);
        if !large && (count == 1 || !archives && count == compacted) {
            return Ok(());
        }
        let [_, earlier] = board.repair_order(Job::Archive, site, own);
        for id in earlier {
            if self.follow(site, id, false).await.is_ok() {
                return Ok(());
            }
        }
        let needed = bytes.saturating_add(open).saturating_mul(2);
        let _space = if archives {
            Some(self.reserve(needed)?)
        } else {
            for q in (p + compacted..count).step_by(compacted as usize) {
                let key = owc_ranking::segment_key(root, q);
                let (ask, silent) = board.try_now(Job::Archive, &key, Purpose::Handover);
                let enough = (ask.len() + silent.len()).clamp(1, 2);
                ensure!(ask.len() >= enough, "too few archivers answer for {key}");
            }
            let free = crate::Limits::default().space(&self.dir);
            ensure!(free >= Some(needed), "not enough free space to split");
            None
        };
        let writer = self.archive_writer()?;
        let name = site.to_owned();
        let scratch = self.split_scratch()?;
        let dir = scratch.path().to_owned();
        let Some((target, split)) = blocking(move || {
            writer.with_store(|s| -> Result<_> {
                let next = count.saturating_mul(2);
                let (mut moves, mut stays, mut divides) = (false, false, false);
                s.each_record(&Segment::from_key(&name), |row| {
                    moves |= segment_of_address(&row.record.url, count) != p;
                    if large && next.is_power_of_two() {
                        let half = segment_of_address(&row.record.url, next);
                        stays |= half == p;
                        divides |= half == p + count;
                    }
                    Ok(())
                })?;
                let target = if moves || !archives {
                    count
                } else if stays && divides {
                    next
                } else {
                    return Ok(None);
                };
                let split = s.prepare_split(&name, target, &dir)?;
                Ok((moves || !archives || split.divides()).then_some((target, split)))
            })
        })
        .await??
        else {
            return Ok(());
        };
        ensure!(ranks == self.keep.archivers(site));
        ensure!(
            !archives || self.raise_segment_count(site, target).await? == target,
            "segment count advanced"
        );
        let destinations = self.deliver_moving(site, target, &split).await?;
        self.compact(site, ranks, None, destinations, scratch, move |_, s| {
            Ok(s.compact_split(&split)?)
        })
        .await?;
        self.announce_split(site);
        Ok(())
    }

    async fn compact(
        &self,
        site: &str,
        ranks: Vec<EndpointId>,
        source: Option<EndpointId>,
        destinations: Vec<(String, Vec<EndpointId>)>,
        scratch: tempfile::TempDir,
        work: impl FnOnce(&str, &mut owc_store::Store) -> Result<(u64, u64)> + Send + 'static,
    ) -> Result<()> {
        let holder = self.archive_writer()?;
        let name = site.to_owned();
        let own = self.endpoint.id();
        let view = self.keep.view.subscribe();
        let used = self.used.clone();
        blocking(move || {
            let _scratch = scratch;
            holder.readers().wait_until_free();
            let board = view.borrow();
            ensure!(
                holders(&board, &name) == ranks
                    && source.is_none_or(|sender| board.index_source(&name, sender, own))
            );
            ensure!(
                destinations
                    .iter()
                    .all(|(key, confirmed)| holders(&board, key) == *confirmed)
            );
            holder.with_store(|s| -> Result<()> {
                account(&used, work(&name, s)?);
                Ok(())
            })
        })
        .await?
    }

    pub(in crate::replication) async fn deliver_moving(
        &self,
        site: &str,
        target: u32,
        split: &owc_store::Split,
    ) -> Result<Vec<(String, Vec<EndpointId>)>> {
        let own = self.endpoint.id();
        let inputs = self.archive_writer()?.with_store(|s| s.transient(site));
        let mut destinations = Vec::new();
        for (key, files) in &split.moving {
            let (destination, order) = self.keep.holders_and_order(Job::Archive, key);
            let mut copies = BTreeMap::<_, usize>::new();
            if !self.keep.archivers(site).contains(&own) {
                let hashes: Vec<_> = files.iter().map(|(file, _)| chunk(*file).hash).collect();
                let (ask, _) = self.keep.try_now(Job::Archive, key, Purpose::Handover);
                for id in ask.into_iter().filter(|&id| id != own) {
                    for hash in self.confirmed_hashes(id, key, &hashes).await {
                        *copies.entry(hash).or_default() += 1;
                    }
                }
            }
            let enough = if inputs {
                1
            } else {
                destination.len().clamp(1, 2)
            };
            for (file, path) in files {
                if copies.get(&chunk(*file).hash) >= Some(&enough) {
                    continue;
                }
                let delivery = Delivery {
                    source: site.into(),
                    target: key.clone(),
                    count: target,
                    file: *file,
                };
                let bytes = Bytes::from(tokio::fs::read(path).await?);
                let mut saved = false;
                for &id in &order {
                    let result = if id == own {
                        self.save_split(own, &delivery, &bytes, None).await
                    } else {
                        self.send_split(id, &delivery, &bytes).await
                    };
                    if result.is_ok() {
                        saved = true;
                        break;
                    }
                }
                ensure!(saved, "no durable receipt for {key}");
            }
            destinations.push((key.clone(), destination));
        }
        Ok(destinations)
    }

    pub(in crate::replication) async fn send_split(
        &self,
        id: EndpointId,
        delivery: &Delivery,
        bytes: &[u8],
    ) -> Result<()> {
        let (conn, mut rx) = self
            .begin(self.address(id).await, &Session::Split(delivery.clone()))
            .await?;
        let mut ready = [0];
        timeout(HANDSHAKE * 2, rx.read_exact(&mut ready)).await??;
        ensure!(ready == [1]);
        let mut tx = conn.open_uni().await?;
        timeout(TRANSFER, tx.write_all(bytes)).await??;
        tx.finish()?;
        ensure!(timeout(TRANSFER, rx.read_to_end(32)).await?? == delivery.file.hash);
        Ok(())
    }

    fn validate_split(&self, sender: EndpointId, delivery: &Delivery) -> Result<()> {
        ensure!(
            !self.fleets.removed(sender)
                && delivery.count.is_power_of_two()
                && delivery.file.id <= i64::MAX as u64
                && (1..=MAX_FILE).contains(&delivery.file.end)
        );
        ensure!(delivery.authorised(&self.keep.view.borrow(), sender, self.endpoint.id()));
        Ok(())
    }

    pub(in crate::replication) async fn accept_split(
        &self,
        conn: Connection,
        mut tx: SendStream,
        delivery: Delivery,
    ) -> Result<()> {
        self.validate_split(conn.remote_id(), &delivery)?;
        ensure!(self.admits(delivery.file.end));
        let permit = self
            .live_bytes
            .acquire_many(delivery.file.end.min(LIVE_BYTES as u64) as u32)
            .await?;
        tx.write_all(&[1]).await?;
        let mut rx = timeout(HANDSHAKE, conn.accept_uni()).await??;
        let bytes =
            Bytes::from(timeout(TRANSFER, rx.read_to_end(delivery.file.end as usize)).await??);
        self.save_split(conn.remote_id(), &delivery, &bytes, Some(permit))
            .await?;
        tx.write_all(&delivery.file.hash).await?;
        tx.finish()?;
        let _ = timeout(HANDSHAKE, tx.stopped()).await;
        Ok(())
    }

    async fn save_split(
        &self,
        sender: EndpointId,
        delivery: &Delivery,
        bytes: &Bytes,
        permit: Option<tokio::sync::SemaphorePermit<'_>>,
    ) -> Result<()> {
        self.validate_split(sender, delivery)?;
        ensure!(self.segment_count(root_site(&delivery.target)).await? == delivery.count);
        let space = self.reserve(delivery.file.end + owc_store::fingerprint::INPUT_BYTES)?;
        ensure!(space.fits_capture(&self.settings));
        let own = self.endpoint.id();
        let view = self.keep.view.subscribe();
        let holder = self.archive_writer()?;
        let request = delivery.clone();
        let data = bytes.clone();
        blocking(move || {
            let board = view.borrow();
            ensure!(request.authorised(&board, sender, own));
            let written = holder.with_store(|s| {
                s.receive_split(&request.target, request.count, request.file, &data)
            })?;
            space.commit(written);
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        drop(permit);
        let site = &delivery.target;
        let copy = delivery.source == *site;
        let ranks = self.keep.archivers(site);
        let onward = Delivery {
            source: site.clone(),
            ..delivery.clone()
        };
        for &next in after(&ranks, own).context("archive ranking changed")? {
            if self.send_split(next, &onward, bytes).await.is_ok() {
                ensure!(ranks == self.keep.archivers(site));
                self.announce_split(site);
                return Ok(());
            }
        }
        self.keep.changed(site);
        ensure!(copy || ranks.len() == 1, "only one holder saved {site}");
        Ok(())
    }

    pub(super) async fn send_replacement(
        &self,
        conn: Connection,
        mut tx: SendStream,
        site: &str,
        count: u32,
        files: Vec<ArchiveChunk>,
        keeps: bool,
    ) -> Result<()> {
        ensure!(files.len() <= MAX_METADATA / 48);
        tx.write_all(&(files.len() as u64).to_le_bytes()).await?;
        for file in &files {
            tx.write_all(&file.id.to_le_bytes()).await?;
            tx.write_all(&file.end.to_le_bytes()).await?;
            tx.write_all(&file.hash).await?;
            timeout(TRANSFER, self.provide(&conn, chunk(*file))).await??;
        }
        let mut ack = timeout(TRANSFER, conn.accept_uni()).await??;
        ensure!(timeout(TRANSFER, ack.read_to_end(32)).await?? == inventory(&files).as_bytes());
        for &file in &files {
            self.saved(site, conn.remote_id(), file, keeps).await?;
        }
        tx.finish()?;
        let _ = timeout(HANDSHAKE, tx.stopped()).await;
        if !keeps {
            return self
                .keep
                .passed_on(self, site, conn.remote_id(), count, &files);
        }
        self.keep
            .confirm(self, site, conn.remote_id(), count, files)
            .await
    }

    pub(super) async fn pull_replacement(
        &self,
        conn: Connection,
        mut rx: RecvStream,
        site: &str,
        count: u32,
        previous: u32,
        indexing: bool,
    ) -> Result<()> {
        let own = self.endpoint.id();
        let sender = conn.remote_id();
        let ranks = self.keep.archivers(site);
        ensure!(indexing != ranks.contains(&own));
        ensure!(!indexing || self.accept_index(site, sender));
        let current = self.segment_count(root_site(site)).await?;
        ensure!(current >= count);
        let (original, inputs) = self.archive_writer()?.with_store(|s| {
            s.seal_site(site)?;
            Ok::<_, io::Error>((s.sealed_chunks(site)?, s.transient(site)))
        })?;
        let mut length = [0; 8];
        timeout(HANDSHAKE, rx.read_exact(&mut length)).await??;
        let length = u64::from_le_bytes(length);
        ensure!(length <= (MAX_METADATA / 48) as u64);
        let mut files = Vec::new();
        let temp = self.split_scratch()?;
        let mut incoming = Vec::new();
        let mut reservations = Vec::new();
        for _ in 0..length {
            let mut header = [0; 48];
            timeout(TRANSFER, rx.read_exact(&mut header)).await??;
            let file = archive_end(&header)?;
            let size = file.end * (2 + u64::from(indexing)) + owc_store::fingerprint::INPUT_BYTES;
            ensure!(self.admits(size));
            reservations.push(self.reserve(size)?);
            let blob = tempfile::NamedTempFile::new_in(temp.path())?;
            receive_blob(conn.clone(), chunk(file).hash, file.end, &blob).await?;
            files.push(file);
            incoming.push((file, blob.into_temp_path().keep()?));
        }
        let (original, destinations) = if original.is_empty() {
            (original, Vec::new())
        } else {
            let bytes = original.iter().map(|f| f.end).sum::<u64>();
            reservations.push(self.reserve(bytes.saturating_mul(2))?);
            let scratch = temp.path().to_owned();
            let holder = self.archive_writer()?;
            let name = site.to_owned();
            let (split, merged) = blocking(move || {
                let split = holder.with_store(|s| {
                    s.prepare_merge(&name, count, current, original, &mut incoming, &scratch)
                })?;
                Ok::<_, io::Error>((split, incoming))
            })
            .await??;
            incoming = merged;
            let destinations = self.deliver_moving(site, current, &split).await?;
            (split.into_original(), destinations)
        };
        let transient =
            indexing && (original.is_empty() || inputs && incoming.len() == files.len());
        let hash = inventory(&files);
        ensure!(!self.fleets.removed(sender));
        let source = indexing.then_some(sender);
        self.compact(site, ranks, source, destinations, temp, move |name, s| {
            ensure!(s.compacted_count(name)? == previous);
            Ok(s.replace_segment(name, count, &original, &incoming, transient)?)
        })
        .await?;
        drop(reservations);
        self.keep.changed(site);
        let mut ack = conn.open_uni().await?;
        ack.write_all(hash.as_bytes()).await?;
        ack.finish()?;
        timeout(TRANSFER, rx.read_to_end(0)).await??;
        Ok(())
    }
}
