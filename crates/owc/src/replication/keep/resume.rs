use super::*;
use crate::replication::{Reply, Request};
use owc_store::{Part, SavedWant};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::replication) enum Dispatch {
    #[default]
    Ranked,
    Rebuilding {
        alongside: bool,
    },
    Active,
    Failed,
}

impl Dispatch {
    pub(super) fn allows(self, ranks: &[EndpointId], own: EndpointId) -> bool {
        match self {
            Self::Ranked | Self::Rebuilding { alongside: true } => ranks.first() == Some(&own),
            Self::Active => ranks.contains(&own),
            _ => false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Action {
    FromTop,
    Take,
    Pass,
}

impl Announcements {
    pub(super) fn schedule(&self, site: &str, action: Action) {
        self.recovery.lock().unwrap().insert((site.into(), action));
        self.recover.notify_one();
    }
}

fn unfinished(store: &owc_store::Store, site: &str) -> io::Result<Vec<SavedWant>> {
    Ok(store
        .wants(site)?
        .into_iter()
        .filter_map(|(want, end)| end.is_none().then_some(want))
        .collect())
}

pub(in crate::replication) struct Routed<'a> {
    keep: &'a Keep,
    site: &'a str,
}

impl Drop for Routed<'_> {
    fn drop(&mut self) {
        self.keep.release(self.site, None);
    }
}

impl Keep {
    pub(super) fn joining(&self, site: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.pieces
            .lock()
            .unwrap()
            .entry(site.into())
            .or_default()
            .joining
            .clone()
    }

    pub(super) async fn hand_back(
        &self,
        peer: &Replication,
        site: &str,
        ranks: &[EndpointId],
        local: bool,
    ) {
        let own = peer.endpoint.id();
        if !ranks.contains(&own) || ranks.first() == Some(&own) {
            return;
        }
        let mut role = self.dispatch(site).subscribe();
        let Ok(current) = role
            .wait_for(|r| !matches!(r, Dispatch::Rebuilding { .. }))
            .await
            .map(|r| *r)
        else {
            return;
        };
        if current != Dispatch::Active && !(local && current == Dispatch::Ranked) {
            return;
        }
        for &id in ranks {
            if id == own || self.holders(site) != ranks || *role.borrow() != current {
                return;
            }
            if self
                .offer_files(peer, id, site, FrontierRequest::Handback(site.to_owned()))
                .await
                .is_ok()
            {
                return;
            }
            if current == Dispatch::Active && *role.borrow() == Dispatch::Ranked {
                self.announcements.schedule(site, Action::FromTop);
                return;
            }
        }
    }

    pub(in crate::replication) fn dispatch(&self, site: &str) -> watch::Sender<Dispatch> {
        self.pieces
            .lock()
            .unwrap()
            .entry(site.into())
            .or_default()
            .dispatch
            .clone()
    }

    pub(in crate::replication) fn finished(&self, site: &str, want: &SavedWant) {
        self.release(site, Some(want));
    }

    fn release(&self, site: &str, want: Option<&SavedWant>) {
        let mut pieces = self.pieces.lock().unwrap();
        let piece = pieces.get_mut(site).unwrap();
        piece.dispatch.send_if_modified(|role| {
            let mut running = piece.live_wants.lock().unwrap();
            if let Some(want) = want {
                running.remove(&(want.name.clone(), want.began));
            } else {
                piece.routed -= 1;
            }
            if *role != Dispatch::Active || !running.is_empty() || piece.routed != 0 {
                return false;
            }
            *role = Dispatch::Ranked;
            true
        });
    }

    pub(super) fn idle(&self, site: &str) -> bool {
        let live = self.live_wants(site);
        *self.dispatch(site).borrow() == Dispatch::Ranked && live.lock().unwrap().is_empty()
    }

    pub(in crate::replication) fn fail_if_writer(&self, site: &str, own: EndpointId) -> bool {
        let board = self.view.borrow();
        let ranks = holders(&board, site);
        self.fail_if(site, |role| role.allows(&ranks, own))
    }

    fn fail_if(&self, site: &str, applies: impl FnOnce(Dispatch) -> bool) -> bool {
        let failed = self.dispatch(site).send_if_modified(|role| {
            if !applies(*role) {
                return false;
            }
            *role = Dispatch::Failed;
            true
        });
        if failed {
            self.announcements.schedule(site, Action::Pass);
        }
        failed
    }

    pub(super) async fn recovery(&self, peer: &Replication) {
        if peer.helper.get().is_none() {
            return;
        }
        if let Ok(writer) = peer.archive_writer() {
            for part in writer.with_store(|s| s.parts()) {
                self.announcements.schedule(&part.site, Action::FromTop);
            }
        }
        let mut work = stream::FuturesUnordered::new();
        loop {
            while work.len() < super::super::routes::MAX_ROOTS {
                let Some((site, action)) = self.announcements.recovery.lock().unwrap().pop_first()
                else {
                    break;
                };
                work.push(async move {
                    if let Err(error) = peer.recover_site(&site, action).await {
                        eprintln!("owc: carrying on with {site}: {error}");
                    }
                });
            }
            tokio::select! {
                _=self.announcements.recover.notified()=>(),
                Some(())=work.next()=>(),
            }
        }
    }
}

impl Replication {
    pub(in crate::replication) fn can_dispatch(&self) -> Result<bool> {
        Ok(self.helper.get().is_some() && self.admits(SignedCapture::space_for(1, 0)?))
    }

    pub(in crate::replication) async fn for_dispatch<'a>(
        &'a self,
        site: &'a str,
    ) -> Result<Option<Routed<'a>>> {
        let own = self.endpoint.id();
        let ranks = self.keep.holders(site);
        let rank = ranks
            .iter()
            .position(|id| *id == own)
            .context("not a holder")?;
        ensure!(self.can_dispatch()?, "dispatcher unavailable for {site}");
        if rank == 0 {
            self.keep.may_write(site, own)?;
            return Ok(None);
        }
        let dispatch = self.keep.dispatch(site);
        let active = *dispatch.borrow() == Dispatch::Active;
        if !active {
            for &id in &ranks[..rank] {
                ensure!(
                    !matches!(
                        self.ask(
                            self.address(id).await,
                            Request::CanDispatch(site.to_owned())
                        )
                        .await,
                        Ok(Reply::Ready)
                    ),
                    "higher dispatcher available for {site}"
                );
            }
        }
        let _joining = self.keep.joining(site).lock_owned().await;
        let board = self.keep.view.borrow();
        ensure!(
            holders(&board, site) == ranks,
            "dispatcher changed for {site}"
        );
        let mut pieces = self.keep.pieces.lock().unwrap();
        let piece = pieces.get_mut(site).unwrap();
        let mut admitted = false;
        dispatch.send_if_modified(|role| {
            let promote = !active && *role == Dispatch::Ranked;
            if promote || *role == Dispatch::Active {
                *role = Dispatch::Active;
                piece.routed += 1;
                admitted = true;
            }
            promote
        });
        ensure!(admitted, "dispatcher changed for {site}");
        Ok(Some(Routed {
            keep: &self.keep,
            site,
        }))
    }

    pub(in crate::replication) async fn accept_site(
        &self,
        from: EndpointId,
        site: &str,
        missing: Option<(String, i64)>,
    ) -> Result<bool> {
        let ranks = self.keep.holders(site);
        if !ranks.contains(&from)
            || !ranks.contains(&self.endpoint.id())
            || self.helper.get().is_none()
            || self.endpoint.is_closed()
            || !self.settings.read().is_ok()
        {
            return Ok(false);
        }
        let _guard = self.keep.joining(site).lock_owned().await;
        let writer = self.archive_writer()?;
        let name = site.to_string();
        let wants = blocking(move || writer.with_store(|s| s.wants(&name))).await??;
        if self.keep.holders(site) != ranks {
            return Ok(false);
        }
        let ended = missing.is_some_and(|(key, began)| {
            wants
                .iter()
                .any(|(w, e)| w.name == key && w.began == began && e.is_some())
        });
        let accepted = if wants.iter().any(|(_, end)| end.is_none()) {
            self.claim(site)
        } else {
            ended
        };
        if accepted {
            self.keep.written(site);
        }
        Ok(accepted)
    }

    fn claim(&self, site: &str) -> bool {
        let admitted = self.admits(1);
        let mut pieces = self.keep.pieces.lock().unwrap();
        let piece = pieces.entry(site.into()).or_default();
        if piece.dispatch.send_if_modified(|role| {
            if *role != Dispatch::Ranked || !admitted {
                return false;
            }
            *role = Dispatch::Rebuilding {
                alongside: piece.frontier.strong_count() != 0,
            };
            true
        }) {
            self.keep.announcements.schedule(site, Action::Take);
        }
        matches!(
            *piece.dispatch.borrow(),
            Dispatch::Active | Dispatch::Rebuilding { .. }
        )
    }

    async fn recover_site(&self, site: &str, action: Action) -> Result<()> {
        let own = self.endpoint.id();
        if action == Action::Take {
            let result = self.rebuild(site).await;
            if result.is_err() && *self.keep.dispatch(site).borrow() == Dispatch::Ranked {
                return Ok(());
            }
            return result.inspect_err(|_| {
                self.keep
                    .fail_if(site, |role| matches!(role, Dispatch::Rebuilding { .. }));
            });
        }
        let (missing, followed) = if action == Action::FromTop {
            let writer = self.archive_writer()?;
            let name = site.to_string();
            let (wants, followed) = blocking(move || {
                writer
                    .with_store(|s| Ok::<_, io::Error>((unfinished(s, &name)?, s.following(&name))))
            })
            .await??;
            let live = self.keep.live_wants(site);
            let running = live.lock().unwrap();
            let Some(want) = wants
                .into_iter()
                .map(|w| (w.name, w.began))
                .find(|w| !running.contains(w))
            else {
                return Ok(());
            };
            (Some(want), followed)
        } else {
            (None, false)
        };
        let mut view = self.keep.view.subscribe();
        let ranks = loop {
            let matched = self.board_matched.notified();
            tokio::pin!(matched);
            matched.as_mut().enable();
            let ranks = holders(&view.borrow_and_update(), site);
            let network = self.network_view();
            if !ranks.is_empty()
                && (action == Action::Pass
                    || !network.catching_up
                        && (!followed || ranks.len() > 1 || network.last_board_match.is_some()))
            {
                break ranks;
            }
            tokio::select! {result=view.changed()=>result?,_=matched=>()};
        };
        let Some(rest) = after(&ranks, own) else {
            return Ok(());
        };
        for &id in &ranks {
            if self.keep.holders(site) != ranks {
                self.keep.announcements.schedule(site, action);
                break;
            }
            if self.endpoint.is_closed() {
                break;
            }
            if id == own {
                if action == Action::Pass {
                    continue;
                }
                if ranks.first() == Some(&own) && !followed && self.keep.idle(site) {
                    for &other in rest {
                        if self.take_back(site, other).await.is_ok() {
                            return Ok(());
                        }
                    }
                }
                let _guard = self.keep.joining(site).lock_owned().await;
                if self.keep.holders(site) != ranks {
                    self.keep.announcements.schedule(site, action);
                    break;
                }
                if missing
                    .as_ref()
                    .is_some_and(|want| self.keep.live_wants(site).lock().unwrap().contains(want))
                    || self.claim(site)
                {
                    break;
                }
            } else if matches!(
                self.ask(
                    self.address(id).await,
                    Request::Resume(site.to_owned(), missing.clone())
                )
                .await,
                Ok(Reply::Ready)
            ) {
                break;
            }
        }
        Ok(())
    }

    async fn rebuild(&self, site: &str) -> Result<()> {
        let writer = self.archive_writer()?;
        let name = site.to_owned();
        let dir = self.dir.clone();
        let own = self.endpoint.id();
        let view = self.keep.view.subscribe();
        let announcements = self.keep.announcements.clone();
        let frontier = self.keep.frontier(site)?;
        let live_wants = self.keep.live_wants(site);
        let work = blocking(move || {
            let part = Part::whole_site(&name);
            {
                let board = view.borrow();
                ensure!(holders(&board, &name).contains(&own));
                writer.with_store(|s| {
                    if s.following(&name) {
                        s.seal_site(&name)?;
                        announcements.committed(&name, true);
                    }
                    Ok::<_, io::Error>(())
                })?;
            }
            let guard = writer.readers().enter();
            let (wants, snapshot, tables) = writer.readers().wait_for_rows(|| {
                writer.with_store(|s| {
                    let (published, read) =
                        owc_store::ReadView::open(&dir, part.clone(), Some(&guard))?;
                    if published.ready != published.committed {
                        return Ok(None);
                    }
                    read.check()?;
                    let tables = read.ready_files(&guard, std::time::Instant::now())?;
                    let mut wants = unfinished(s, &name)?;
                    let mut running = live_wants.lock().unwrap();
                    wants.retain(|w| running.insert((w.name.clone(), w.began)));
                    Ok(Some((wants, s.part_snapshot(&part)?, tables)))
                })
            })?;
            frontier.rebuild(wants, snapshot, &tables)
        })
        .await??;
        let dispatch = self.keep.dispatch(site);
        ensure!(self.keep.holders(site).contains(&own));
        let live = self.keep.live_wants(site);
        ensure!(dispatch.send_if_modified(|role| {
            if !matches!(role, Dispatch::Rebuilding { .. }) {
                return false;
            }
            *role = if live.lock().unwrap().is_empty() {
                Dispatch::Ranked
            } else {
                Dispatch::Active
            };
            true
        }));
        self.resume_wants(work).await
    }

    pub(super) fn can_take_back(&self, site: &str, from: EndpointId) -> bool {
        downstream(&self.keep.holders(site), self.endpoint.id(), from)
            && self.helper.get().is_some()
            && !self.endpoint.is_closed()
            && !self.fleets.removed(from)
            && self.settings.read().is_ok()
            && self.admits(1)
            && self.keep.idle(site)
    }

    pub(super) async fn take_back(&self, site: &str, from: EndpointId) -> Result<()> {
        ensure!(self.can_take_back(site, from));
        let guard = self.keep.joining(site).lock_owned().await;
        ensure!(self.can_take_back(site, from));
        self.receive_files(site, from, Receive::Handback).await?;
        #[cfg(test)]
        let gate = self.keep.final_comparison.lock().unwrap().take();
        #[cfg(test)]
        if let Some((ready, resume)) = gate {
            ready.send(()).unwrap();
            resume.await?;
        }
        self.follow(site, from, false).await?;
        ensure!(self.can_take_back(site, from));
        let writer = self.archive_writer()?;
        let name = site.to_owned();
        let unfinished = blocking(move || writer.with_store(|s| unfinished(s, &name))).await??;
        if !unfinished.is_empty() {
            ensure!(self.claim(site));
        }
        drop(guard);
        self.keep.written(site);
        Ok(())
    }

    pub(super) async fn pass_back(
        &self,
        site: &str,
        to: EndpointId,
        prefix: Option<ArchiveFile>,
        tx: &mut SendStream,
        ack: &mut iroh::endpoint::RecvStream,
    ) -> Result<()> {
        use tokio::io::AsyncReadExt;
        let writer = self.archive_writer()?;
        let dispatch = self.keep.dispatch(site);
        let own = self.endpoint.id();
        let open = writer.with_store(|s| {
            if s.following(site) {
                Ok(None)
            } else {
                s.open_bytes(site)
            }
        })?;
        if open.is_none() && *dispatch.borrow() != Dispatch::Active {
            return Ok(());
        }
        if let Some((file, input)) = open {
            let mut input = tokio::fs::File::from_std(input);
            let mut length = file.end;
            if let Some(previous) = prefix.filter(|f| f.id == file.id) {
                input = check_prefix(input, file, previous).await?;
                length -= previous.end;
            }
            let mut header = vec![5];
            header.extend(file.id.to_le_bytes());
            header.extend(file.end.to_le_bytes());
            header.extend(file.hash);
            tx.write_all(&header).await?;
            ensure!(
                timeout(TRANSFER, tokio::io::copy(&mut input.take(length), tx)).await?? == length
            );
            let mut saved = [0; 48];
            timeout(TRANSFER, ack.read_exact(&mut saved)).await??;
            ensure!(saved == header[1..]);
        }
        tx.write_all(&[6; 49]).await?;
        let mut accepted = [0];
        timeout(HANDSHAKE, ack.read_exact(&mut accepted)).await??;
        ensure!(accepted == [1]);
        let view = self.keep.view.subscribe();
        let name = site.to_owned();
        let live = self.keep.live_wants(site);
        blocking(move || {
            let board = view.borrow();
            ensure!(downstream(&holders(&board, &name), to, own));
            dispatch.send_if_modified(|role| {
                if *role != Dispatch::Active {
                    return false;
                }
                *role = Dispatch::Ranked;
                live.lock().unwrap().clear();
                true
            });
            writer.with_store(|s| {
                ensure!(!s.following(&name));
                s.seal_site(&name)?;
                Ok::<_, anyhow::Error>(())
            })?;
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        self.keep.changed(site);
        Ok(())
    }
}
