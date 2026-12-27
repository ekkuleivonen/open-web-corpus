use super::*;
use crate::running_peer::{Reply, Request};

type Forwarded = BTreeMap<[u8; 32], EndpointId>;

impl View {
    pub(in crate::running_peer) fn indexes(&self, site: &str) -> Vec<EndpointId> {
        ranks(&self.board, Job::Index, site)
    }

    pub(super) fn index_source(&self, site: &str, from: EndpointId, to: EndpointId) -> bool {
        let planned_i = self.indexes(site);
        let planned_a = holders(self, site);
        if planned_i.contains(&to)
            && (planned_a.contains(&from) || downstream(&planned_i, from, to))
        {
            return true;
        }
        let all_i = self.all_indexers(site);
        all_i.contains(&to)
            && (self.all_archivers(site).contains(&from) || downstream(&all_i, from, to))
    }

    pub(super) fn index_input(&self, site: &str, from: EndpointId, to: EndpointId) -> bool {
        let planned_i = self.indexes(site);
        let planned_a = holders(self, site);
        if planned_i.contains(&to) && (planned_a.contains(&from) || planned_i.contains(&from)) {
            return true;
        }
        let all_i = self.all_indexers(site);
        all_i.contains(&to) && (self.all_archivers(site).contains(&from) || all_i.contains(&from))
    }

    pub(super) fn sends(&self, site: &str, from: EndpointId, to: EndpointId) -> bool {
        let planned = holders(self, site);
        downstream(&planned, from, to)
            || (!planned.contains(&to)
                && (downstream(&self.active_archivers(site, to), from, to)
                    || (!self.indexes(site).contains(&to)
                        && downstream(&self.all_archivers(site), from, to))))
            || (!self.archives_for(site, to) && self.index_source(site, from, to))
    }
}

impl RunningPeer {
    pub(in crate::running_peer) async fn archived(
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

    pub(in crate::running_peer) async fn confirmed_hashes(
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
        let notify = self.clone();
        owc_store::RowsPolicy {
            index_site: Box::new(move |site| {
                let view = peer.keep.board();
                view.indexes(site).contains(&own)
                    || peer.keeps_tables(site)
                    || view.active_indexers(site, own).contains(&own)
                    || peer
                        .archive_writer()
                        .is_ok_and(|w| w.with_store(|s| s.transient(site)))
            }),
            published: Box::new(move |site| {
                if !notify.keep.indexers(site).contains(&own) {
                    notify.keep.mark_displaced();
                    notify.report_changed.notify_one();
                }
                announcements.cleanup.push(site);
            }),
            ..Default::default()
        }
    }

    pub(in crate::running_peer) fn accept_index(&self, site: &str, from: EndpointId) -> bool {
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

    pub(super) async fn cleanup_indexes(&self, peer: &RunningPeer) {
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
        peer: &RunningPeer,
        site: &str,
        forwarded: bool,
        keeps_tables: bool,
    ) -> Result<BTreeSet<Hash>> {
        let own = peer.endpoint.id();
        let archivers = self.archivers(site);
        let planned_indexes = self.indexers(site);
        let active_indexes = if planned_indexes.contains(&own) || keeps_tables {
            self.active_indexers(site, own)
        } else {
            planned_indexes
        };
        if self.archives_for(site, own)
            || after(&active_indexes, own).is_some_and(|rest| !rest.is_empty() && !forwarded)
        {
            return Ok(BTreeSet::new());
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
        Ok(read)
    }

    pub(in crate::running_peer) async fn cleanup_index(
        &self,
        peer: &RunningPeer,
        site: String,
    ) -> Result<()> {
        let ask = || self.ask_to_drop_inputs(peer, &site);
        if let Some(Some(confirmed)) = self.delete_once_read(peer, &site, ask).await?
            && let Some(segment) = self.segments.lock().unwrap().get_mut(&site)
        {
            segment
                .forwarded
                .retain(|hash, id| confirmed.get(hash) != Some(id));
        }
        peer.report_changed.notify_one();
        Ok(())
    }

    async fn ask_to_drop_inputs(
        &self,
        peer: &RunningPeer,
        site: &str,
    ) -> Result<Option<impl FnMut(&View) -> io::Result<(u64, Option<Forwarded>)> + Send + use<>>>
    {
        let writer = peer.archive_writer()?;
        let own = peer.endpoint.id();
        let keeps_tables = peer.keeps_tables(site);
        let mut forwarded = self
            .segments
            .lock()
            .unwrap()
            .get(site)
            .map(|p| p.forwarded.clone())
            .unwrap_or_default();
        let archived = self
            .confirmed_inputs(peer, site, !forwarded.is_empty(), keeps_tables)
            .await?;
        let announcements = self.announcements.clone();
        let site = site.to_owned();
        Ok(Some(move |board: &View| {
            let archives = holders(board, &site);
            if archives.is_empty() {
                return Ok((0, None));
            }
            let planned_indexes = board.indexes(&site);
            let indexes = if planned_indexes.contains(&own) || keeps_tables {
                board.active_indexers(&site, own)
            } else {
                planned_indexes
            };
            let archive = board.archives_for(&site, own);
            let freed = writer.with_store(|s| {
                announcements.unforwarded.lock().unwrap().remove(&site);
                if archive && (!s.sealed_chunks(&site)?.is_empty() || s.open_chunk(&site).is_some())
                {
                    s.select_storage(&site, true)?;
                }
                if let Some(rest) = after(&indexes, own) {
                    if archive {
                        return Ok(0);
                    }
                    if !s.transient(&site) {
                        if s.sealed_chunks(&site)?.is_empty()
                            && (s.open_chunk(&site).is_none() || s.following(&site))
                        {
                            s.retain_index(&site, &[])?;
                        } else {
                            announcements.archive.push(&site, Change::Sealed, None);
                            return Ok(0);
                        }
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
                    let freed =
                        s.drop_inputs(&site, |file| archived.contains(&chunk(*file).hash))?;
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
                }
                if !archive && s.has_site(&site) {
                    announcements.archive.push(&site, Change::Sealed, None);
                }
                Ok(0)
            })?;
            Ok((freed, (freed > 0).then(|| std::mem::take(&mut forwarded))))
        }))
    }

    fn feeds_index(&self, peer: &RunningPeer, site: &str) -> bool {
        let own = peer.endpoint.id();
        let planned = self.archivers(site);
        let active = self.active_archivers(site, own);
        let first_reachable = if planned.contains(&own) {
            self.try_now(Job::Archive, site, Purpose::Handover)
                .0
                .first()
                == Some(&own)
        } else {
            self.no_planned_reachable(Job::Archive, site) && active.first() == Some(&own)
        };
        first_reachable
            || self.all_archivers(site).contains(&own)
                && peer.archive_writer().is_ok_and(|w| {
                    w.with_store(|s| {
                        if s.transient(site) {
                            return false;
                        }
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

    pub(in crate::running_peer) async fn tell_index(
        &self,
        peer: &RunningPeer,
        site: &str,
        change: Change,
        failed: Option<EndpointId>,
    ) {
        let own = peer.endpoint.id();
        let archives = self.active_archivers(site, own);
        let active_i = self.active_indexers(site, own);
        let all_i = self.ask_first(Job::Index, site.as_bytes());
        if change == Change::Sealed {
            self.announcements.cleanup.push(site);
        }
        let primary = self.feeds_index(peer, site);
        let onward = if active_i.contains(&own) {
            match failed {
                Some(id) => after(&active_i, id)
                    .filter(|rest| !rest.is_empty())
                    .or_else(|| {
                        let start = after(&all_i, own).unwrap_or_default();
                        after(start, id)
                    })
                    .unwrap_or_default(),
                None => after(&active_i, own).unwrap_or_default(),
            }
        } else {
            &[]
        };
        let overlap_failed =
            failed.is_some_and(|id| downstream(&archives, own, id) && active_i.contains(&id));
        let start = if (primary || overlap_failed) && all_i.first() != Some(&own) {
            match failed {
                Some(id) => after(&all_i, id).unwrap_or_default(),
                None => all_i.as_slice(),
            }
        } else {
            &[]
        };
        for rest in [start, onward] {
            for &id in rest {
                if id == own {
                    if let Ok(writer) = peer.archive_writer() {
                        writer.with_store(|s| s.wake_rows());
                    }
                    break;
                }
                if archives.contains(&id) {
                    if primary && downstream(&archives, id, own) {
                        continue;
                    }
                    if archives.contains(&own) {
                        break;
                    }
                    if change != Change::Sealed {
                        continue;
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

    pub(in crate::running_peer) async fn index_reconcile(
        &self,
        peer: &RunningPeer,
        site: &str,
        only: Option<EndpointId>,
        live: bool,
    ) {
        let own = peer.endpoint.id();
        let archives = self.active_archivers(site, own);
        let active_i = self.active_indexers(site, own);
        let all_i = self.ask_first(Job::Index, site.as_bytes());
        self.announcements.cleanup.push(site);
        self.announcements
            .index
            .push(site, Change::existing(live), None);
        if self.feeds_index(peer, site) {
            for id in all_i {
                if id == own {
                    break;
                }
                if archives.contains(&id) {
                    continue;
                }
                if only.is_some_and(|p| p != id) || self.offer_sealed(peer, id, site).await.is_ok()
                {
                    break;
                }
            }
        } else if !archives.contains(&own)
            && active_i.contains(&own)
            && only.is_none_or(|id| archives.contains(&id))
        {
            self.catch_up(peer, site, None).await;
        }
    }

    pub(in crate::running_peer) async fn catch_up(
        &self,
        peer: &RunningPeer,
        site: &str,
        failed: Option<EndpointId>,
    ) {
        let own = peer.endpoint.id();
        let sources = {
            let view = self.view.borrow();
            ids(owc_ranking::index_sources(
                &view.board,
                site.as_bytes(),
                &own.to_string(),
            ))
        };
        let archivers = self.active_archivers(site, own);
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
            reached |= followed && (archiver || !compared.empty && !peer.lacks_any(site));
            if archiver && followed {
                unheld.push(compared.unheld);
            }
        }
        peer.lacks_any(site);
        if !unheld.is_empty()
            && unheld.iter().all(|unheld| *unheld)
            && let Ok(writer) = peer.archive_writer()
            && let Err(error) = writer.with_store(|s| s.seal_open(site))
        {
            tracing::warn!(%site, %error, "cannot seal an input that no archiver has");
        }
        self.offer_unknown_inputs(peer, site).await;
    }

    async fn offer_unknown_inputs(&self, peer: &RunningPeer, site: &str) {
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
