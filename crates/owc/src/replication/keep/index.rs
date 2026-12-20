use super::*;

impl View {
    pub(in crate::replication) fn indexes(&self, site: &str) -> Vec<EndpointId> {
        first_three(&ranking_for(&self.board, Job::Index, site.as_bytes()))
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
    pub(crate) fn rows_policy(self: &Arc<Self>) -> owc_store::RowsPolicy {
        let peer = self.clone();
        let own = self.endpoint.id();
        let announcements = self.keep.announcements.clone();
        owc_store::RowsPolicy {
            index_site: Box::new(move |site| peer.keep.index_holders(site).contains(&own)),
            published: Box::new(move |site| announcements.cleanup(site)),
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

impl Announcements {
    pub(super) fn cleanup(&self, site: &str) {
        self.cleanup.lock().unwrap().insert(site.into());
        self.clean.notify_one();
    }
}

impl Keep {
    pub(super) fn forwarded(&self, site: &str, count: u32, id: EndpointId, files: &[ArchiveFile]) {
        let mut pieces = self.pieces.lock().unwrap();
        let piece = pieces.entry(site.into()).or_default();
        for file in files {
            piece.forwarded.insert((count, file.hash), id);
        }
        self.announcements.cleanup(site);
    }

    pub(super) async fn cleanup_indexes(&self, peer: &Replication) {
        loop {
            self.announcements.clean.notified().await;
            let sites = std::mem::take(&mut *self.announcements.cleanup.lock().unwrap());
            for site in sites {
                if let Err(e) = self.cleanup_index(peer, site).await {
                    eprintln!("owc: retiring index inputs: {e:#}");
                }
            }
        }
    }

    pub(in crate::replication) async fn cleanup_index(
        &self,
        peer: &Replication,
        site: String,
    ) -> Result<()> {
        let writer = peer.archive_writer()?;
        let own = peer.endpoint.id();
        let view = self.view.subscribe();
        let used = peer.used.clone();
        let mut forwarded = self
            .pieces
            .lock()
            .unwrap()
            .get(&site)
            .map(|p| p.forwarded.clone())
            .unwrap_or_default();
        let announcements = self.announcements.clone();
        let removed = blocking(move || {
            loop {
                writer.readers().wait_until_free();
                let board = view.borrow();
                let archives = holders(&board, &site);
                if archives.is_empty() {
                    return Ok::<_, io::Error>(None);
                }
                let indexes = board.indexes(&site);
                let archive = archives.contains(&own);
                let result = writer.with_store(|s| {
                    if archive {
                        s.select_storage(&site, true)?;
                    }
                    if let Some(rest) = after(&indexes, own) {
                        if archive {
                            return Ok(0);
                        }
                        if !s.transient(&site) {
                            announcements.archive.push(&site, false, None);
                            return Ok(0);
                        }
                        let count = s.compacted_count(&site)?;
                        let bytes = s.drop_inputs(&site, |f| {
                            rest.is_empty()
                                || forwarded
                                    .get(&(count, f.hash))
                                    .is_some_and(|id| rest.contains(id))
                        })?;
                        if bytes > 0 {
                            for file in s.sealed_archives(&site)? {
                                forwarded.remove(&(count, file.hash));
                            }
                        }
                        return Ok(bytes);
                    }
                    if s.transient(&site) {
                        s.seal_site(&site)?;
                        return s.let_go(&site, &s.sealed_archives(&site)?);
                    }
                    if s.indexed(&site) {
                        s.discard_tables(&site)?;
                    }
                    Ok(0)
                });
                match result {
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                    result => {
                        let bytes = result?;
                        used.update(
                            super::super::Ordering::Relaxed,
                            super::super::Ordering::Relaxed,
                            |n| n.saturating_sub(bytes),
                        );
                        return Ok((bytes > 0).then_some((site, forwarded)));
                    }
                }
            }
        })
        .await??;
        if let Some((site, confirmed)) = removed
            && let Some(piece) = self.pieces.lock().unwrap().get_mut(&site)
        {
            piece
                .forwarded
                .retain(|hash, id| confirmed.get(hash) != Some(id));
        }
        Ok(())
    }

    fn feeds_index(&self, peer: &Replication, site: &str, archives: &[EndpointId]) -> bool {
        let own = peer.endpoint.id();
        archives.first() == Some(&own)
            || archives.contains(&own)
                && peer.archive_writer().is_ok_and(|w| {
                    w.with_store(|s| {
                        if s.open_archive(site).is_some() {
                            return !s.following(site);
                        }
                        s.sealed_archives(site).is_ok_and(|files| {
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
        live: bool,
        failed: Option<EndpointId>,
    ) {
        let own = peer.endpoint.id();
        let archives = self.archive_holders(site);
        let indexes = self.index_holders(site);
        if !live {
            self.announcements.cleanup(site);
        }
        let taking_over =
            failed.is_none() && self.announcements.start_index.lock().unwrap().remove(site);
        let primary =
            (taking_over && archives.contains(&own)) || self.feeds_index(peer, site, &archives);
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
                    if archives.contains(&own) || live {
                        break;
                    }
                } else if self.queue_site(id, site, live).await {
                    break;
                }
                if self
                    .offer_files(peer, id, site, FrontierRequest::IndexOffer(site.into()))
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
        let archives = self.archive_holders(site);
        let indexes = self.index_holders(site);
        self.announcements.cleanup(site);
        self.announcements.index.push(site, live, None);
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
        } else if !archives.contains(&own) && indexes.contains(&own) && only.is_none() {
            self.catch_up(peer, site, None).await;
        }
    }

    pub(super) async fn catch_up(
        &self,
        peer: &Replication,
        site: &str,
        failed: Option<EndpointId>,
    ) {
        let indexes = self.index_holders(site);
        let Some(rank) = indexes.iter().position(|id| *id == peer.endpoint.id()) else {
            return;
        };
        let earlier = &indexes[..rank];
        let archives = self.archive_holders(site);
        for &id in earlier
            .iter()
            .rev()
            .chain(archives.iter().filter(|id| !earlier.contains(id)))
        {
            if Some(id) != failed
                && timeout(TRANSFER, peer.follow(site, id, false))
                    .await
                    .is_ok_and(|r| r.is_ok())
            {
                break;
            }
        }
    }
}
