use super::*;
use crate::replication::{Reply, Request};

impl View {
    pub(in crate::replication) fn indexes(&self, site: &str) -> Vec<EndpointId> {
        ranks(&self.board, Job::Index, site)
    }

    pub(super) fn index_source(&self, site: &str, from: EndpointId, to: EndpointId) -> bool {
        let indexes = self.indexes(site);
        indexes.contains(&to)
            && (holders(self, site).contains(&from) || downstream(&indexes, from, to))
    }

    pub(super) fn index_input(&self, site: &str, from: EndpointId, to: EndpointId) -> bool {
        let indexes = self.indexes(site);
        indexes.contains(&to) && (holders(self, site).contains(&from) || indexes.contains(&from))
    }

    pub(super) fn sends(&self, site: &str, from: EndpointId, to: EndpointId) -> bool {
        let ranks = holders(self, site);
        downstream(&ranks, from, to) || (!ranks.contains(&to) && self.index_source(site, from, to))
    }
}

impl Replication {
    pub(in crate::replication) async fn archived(
        &self,
        site: String,
        hashes: Vec<Hash>,
    ) -> Result<Reply> {
        let own = self.endpoint.id();
        let view = self.keep.view.subscribe();
        let writer = self.archive_writer()?;
        let reply = blocking(move || {
            let board = view.borrow();
            if !holders(&board, &site).contains(&own) {
                return Ok(Reply::Refused);
            }
            writer.with_store(|s| -> Result<Reply> {
                if s.transient(&site) || s.is_broken() {
                    return Ok(Reply::Refused);
                }
                let files = s.archived_hashes(&site)?;
                Ok(Reply::Archived(
                    hashes
                        .iter()
                        .map(|h| files.contains(h.as_bytes()))
                        .collect(),
                ))
            })
        })
        .await??;
        if self.leaving.load(super::super::Ordering::Acquire) {
            return Ok(Reply::Refused);
        }
        Ok(reply)
    }

    pub(in crate::replication) async fn confirmed_hashes(
        &self,
        id: EndpointId,
        site: &str,
        hashes: &[Hash],
    ) -> BTreeSet<Hash> {
        let mut confirmed = BTreeSet::new();
        for batch in hashes.chunks(super::super::protocol::MAX_METADATA / 128) {
            let request = Request::Archived(site.into(), batch.to_vec());
            let Ok(Reply::Archived(found)) = self.ask(self.address(id).await, request).await else {
                break;
            };
            if found.len() != batch.len() {
                break;
            }
            confirmed.extend(
                batch
                    .iter()
                    .zip(found)
                    .filter_map(|(&hash, present)| present.then_some(hash)),
            );
        }
        confirmed
    }

    pub(crate) fn rows_policy(self: &Arc<Self>) -> owc_store::RowsPolicy {
        let peer = self.clone();
        let own = self.endpoint.id();
        let announcements = self.keep.announcements.clone();
        owc_store::RowsPolicy {
            index_site: Box::new(move |site| {
                peer.keep.indexers(site).contains(&own) || peer.keeps_tables(site)
            }),
            published: Box::new(move |site| announcements.cleanup.push(site)),
            ..Default::default()
        }
    }

    pub(in crate::replication) fn accept_index(&self, site: &str, from: EndpointId) -> bool {
        self.keep
            .view
            .borrow()
            .index_source(site, from, self.endpoint.id())
    }
}

impl Keep {
    pub(super) fn forwarded(
        &self,
        writer: &owc_crawl::CrawlStore,
        site: &str,
        id: EndpointId,
        files: &[ArchiveChunk],
    ) {
        let mut segments = self.segments.lock().unwrap();
        let segment = segments.entry(site.into()).or_default();
        for file in files {
            segment.forwarded.insert(file.hash, id);
        }
        drop(segments);
        if writer.with_store(|s| s.transient(site)) {
            self.announcements.cleanup.push(site);
        }
    }

    pub(super) async fn cleanup_indexes(&self, peer: &Replication) {
        loop {
            for site in self.announcements.cleanup.next().await {
                if let Err(e) = self.cleanup_index(peer, site.clone()).await {
                    tracing::warn!(%site, error = format!("{e:#}"), "retiring index inputs failed");
                }
            }
        }
    }

    async fn confirmed_inputs(
        &self,
        peer: &Replication,
        site: &str,
        forwarded: bool,
        keeps_tables: bool,
    ) -> Result<(Vec<EndpointId>, BTreeSet<Hash>)> {
        let own = peer.endpoint.id();
        let archivers = self.archivers(site);
        if archivers.contains(&own)
            || after(&self.indexers(site), own)
                .map_or(!keeps_tables, |rest| !rest.is_empty() && !forwarded)
        {
            return Ok((archivers, BTreeSet::new()));
        }
        let writer = peer.archive_writer()?;
        let name = site.to_owned();
        let hashes = blocking(move || {
            writer.with_store(|s| {
                if !s.transient(&name) || !s.indexed(&name) {
                    return Ok::<_, io::Error>(Vec::new());
                }
                Ok(s.sealed_chunks(&name)?
                    .into_iter()
                    .map(|f| chunk(f).hash)
                    .collect())
            })
        })
        .await??;
        let mut read = BTreeSet::new();
        if !hashes.is_empty() {
            let ask = self.try_now(Job::Archive, site, Purpose::Handover).0;
            let copies = peer.read_by(&ask, site, &hashes).await;
            read.extend(hashes.into_iter().filter(|hash| {
                let copies = copies.iter().filter(|(_, read)| read.contains(hash));
                copies.count() >= archivers.len().min(2)
            }));
        }
        Ok((archivers, read))
    }

    pub(in crate::replication) async fn cleanup_index(
        &self,
        peer: &Replication,
        site: String,
    ) -> Result<()> {
        let writer = peer.archive_writer()?;
        loop {
            wait_for_readers(&writer).await?;
            match self.cleanup_if_read(peer, site.clone()).await {
                Err(error) if has_new_reader(&error) => {}
                done => return done,
            }
        }
    }

    async fn cleanup_if_read(&self, peer: &Replication, site: String) -> Result<()> {
        let writer = peer.archive_writer()?;
        let own = peer.endpoint.id();
        let view = self.view.subscribe();
        let keeps_tables = peer.keeps_tables(&site);
        let used = peer.used.clone();
        let mut forwarded = self
            .segments
            .lock()
            .unwrap()
            .get(&site)
            .map(|p| p.forwarded.clone())
            .unwrap_or_default();
        let (archivers, archived) = self
            .confirmed_inputs(peer, &site, !forwarded.is_empty(), keeps_tables)
            .await?;
        let announcements = self.announcements.clone();
        let removed = blocking(move || {
            let freed = {
                let board = view.borrow();
                let archives = holders(&board, &site);
                if archives.is_empty() || archives != archivers || board.has_changed() {
                    return Ok(None);
                }
                let indexes = board.indexes(&site);
                let archive = archives.contains(&own);
                writer.with_store(|s| {
                    announcements.unforwarded.lock().unwrap().remove(&site);
                    if archive {
                        s.select_storage(&site, true)?;
                    }
                    if let Some(rest) = after(&indexes, own) {
                        if archive {
                            return Ok(0);
                        }
                        if !s.transient(&site) {
                            announcements.archive.push(&site, Change::Sealed, None);
                            return Ok(0);
                        }
                        let confirmed = |file: &ArchiveChunk| {
                            archived.contains(&chunk(*file).hash)
                                && (rest.is_empty()
                                    || forwarded
                                        .get(&file.hash)
                                        .is_some_and(|id| rest.contains(id)))
                        };
                        let bytes = s.drop_inputs(&site, confirmed)?;
                        let kept = s.sealed_chunks(&site)?;
                        if !kept.iter().all(confirmed) {
                            announcements
                                .unforwarded
                                .lock()
                                .unwrap()
                                .insert(site.clone());
                        }
                        if bytes > 0 {
                            for file in kept {
                                forwarded.remove(&file.hash);
                            }
                        }
                        return Ok(bytes);
                    }
                    if s.transient(&site) {
                        s.seal_open(&site)?;
                        let mut freed = 0;
                        if keeps_tables {
                            freed =
                                s.drop_inputs(&site, |file| archived.contains(&chunk(*file).hash))?;
                        }
                        if !s.sealed_chunks(&site)?.is_empty() {
                            s.select_storage(&site, true)?;
                            announcements.archive.push(&site, Change::Sealed, None);
                        } else if !keeps_tables {
                            return s.let_go(&site, &[]);
                        }
                        return Ok(freed);
                    }
                    if !keeps_tables && s.has_tables(&site) {
                        s.discard_tables(&site)?;
                    } else if keeps_tables && !archive {
                        announcements.archive.push(&site, Change::Sealed, None);
                    }
                    Ok(0)
                })?
            };
            account(&used, (freed, 0));
            Ok::<_, io::Error>((freed > 0).then_some((site, forwarded)))
        })
        .await??;
        if let Some((site, confirmed)) = removed
            && let Some(segment) = self.segments.lock().unwrap().get_mut(&site)
        {
            segment
                .forwarded
                .retain(|hash, id| confirmed.get(hash) != Some(id));
        }
        Ok(())
    }

    fn feeds_index(&self, peer: &Replication, site: &str, archives: &[EndpointId]) -> bool {
        let own = peer.endpoint.id();
        let (reachable, _) = self.try_now(Job::Archive, site, Purpose::Handover);
        reachable.first() == Some(&own)
            || archives.contains(&own)
                && peer.archive_writer().is_ok_and(|w| {
                    w.with_store(|s| {
                        if s.open_chunk(site).is_some() {
                            return !s.following(site);
                        }
                        s.sealed_chunks(site).is_ok_and(|files| {
                            files
                                .iter()
                                .any(|f| s.written_here(site, f.id).unwrap_or(false))
                        })
                    })
                })
    }

    pub(in crate::replication) async fn tell_index(
        &self,
        peer: &Replication,
        site: &str,
        change: Change,
        failed: Option<EndpointId>,
    ) {
        let own = peer.endpoint.id();
        let archives = self.archivers(site);
        let indexes = self.indexers(site);
        if change == Change::Sealed {
            self.announcements.cleanup.push(site);
        }
        let primary = self.feeds_index(peer, site, &archives);
        let onward = after(&indexes, own).unwrap_or_default();
        let overlap_failed =
            failed.is_some_and(|id| downstream(&archives, own, id) && indexes.contains(&id));
        let start = if (primary || overlap_failed) && indexes.first() != Some(&own) {
            indexes.as_slice()
        } else {
            &[]
        };
        for chain in [start, onward] {
            let rest = match failed {
                Some(id) => after(chain, id).unwrap_or_default(),
                None => chain,
            };
            for &id in rest {
                if archives.contains(&id) {
                    if primary && downstream(&archives, id, own) {
                        continue;
                    }
                    if archives.contains(&own) || change != Change::Sealed {
                        break;
                    }
                } else if self.queue_site(id, site, change).await {
                    break;
                }
                if self
                    .offer_files(
                        peer,
                        id,
                        site,
                        FrontierRequest::IndexOffer(site.into()),
                        None,
                    )
                    .await
                    .is_ok()
                {
                    break;
                }
            }
        }
    }

    pub(in crate::replication) async fn index_reconcile(
        &self,
        peer: &Replication,
        site: &str,
        only: Option<EndpointId>,
        live: bool,
    ) {
        let own = peer.endpoint.id();
        let archives = self.archivers(site);
        let indexes = self.indexers(site);
        self.announcements.cleanup.push(site);
        self.announcements
            .index
            .push(site, Change::existing(live), None);
        if self.feeds_index(peer, site, &archives) {
            for id in indexes {
                if archives.contains(&id) {
                    continue;
                }
                if only.is_some_and(|p| p != id) || self.offer_sealed(peer, id, site).await.is_ok()
                {
                    break;
                }
            }
        } else if !archives.contains(&own)
            && indexes.contains(&own)
            && only.is_none_or(|id| archives.contains(&id))
        {
            self.catch_up(peer, site, None).await;
        }
    }

    pub(in crate::replication) async fn catch_up(
        &self,
        peer: &Replication,
        site: &str,
        failed: Option<EndpointId>,
    ) {
        let sources = {
            let view = self.view.borrow();
            ids(owc_ranking::index_sources(
                &view.board,
                site.as_bytes(),
                &peer.endpoint.id().to_string(),
            ))
        };
        let archivers = self.archivers(site);
        let (_, silent) = self.try_now(Job::Archive, site, Purpose::Handover);
        let mut reached = false;
        let mut unheld = Vec::new();
        for id in sources {
            let archiver = archivers.contains(&id);
            if Some(id) == failed || (reached && (!archiver || silent.contains(&id))) {
                continue;
            }
            let mut compared = Compared::default();
            let followed = peer.compare(site, id, false, &mut compared).await.is_ok();
            reached |= followed && (archiver || !compared.empty);
            if archiver && followed {
                unheld.push(compared.unheld);
            }
        }
        if let Err(error) = peer.settle_lacking(site) {
            tracing::warn!(%site, error = format!("{error:#}"), "cannot tell which files are missing");
        }
        if !unheld.is_empty()
            && unheld.iter().all(|unheld| *unheld)
            && let Ok(writer) = peer.archive_writer()
            && let Err(error) = writer.with_store(|s| s.seal_open(site))
        {
            tracing::warn!(%site, %error, "cannot seal an input that no archiver has");
        }
        self.offer_unknown_inputs(peer, site).await;
    }

    async fn offer_unknown_inputs(&self, peer: &Replication, site: &str) {
        let Ok(writer) = peer.archive_writer() else {
            return;
        };
        let name = site.to_owned();
        let inputs = blocking(move || {
            writer.with_store(|s| s.transient(&name).then(|| s.sealed_chunks(&name)))
        });
        let inputs = match inputs.await {
            Ok(Some(Ok(inputs))) => inputs,
            _ => Vec::new(),
        };
        let mut unknown: Vec<_> = inputs.into_iter().map(|file| chunk(file).hash).collect();
        let archivers = self.try_now(Job::Archive, site, Purpose::Handover).0;
        for &id in &archivers {
            let confirmed = peer.confirmed_hashes(id, site, &unknown).await;
            unknown.retain(|hash| !confirmed.contains(hash));
        }
        peer.note_unheld(site, !unknown.is_empty() && !archivers.is_empty());
        for id in archivers {
            let offer = FrontierRequest::ArchiveOffer(site.into());
            if unknown.is_empty() || self.offer_files(peer, id, site, offer, None).await.is_ok() {
                return;
            }
        }
    }
}
