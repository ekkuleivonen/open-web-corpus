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

impl Keep {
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
        let live = self.live_wants(site);
        self.dispatch(site).send_if_modified(|role| {
            let mut running = live.lock().unwrap();
            running.remove(&(want.name.clone(), want.began));
            if *role != Dispatch::Active || !running.is_empty() {
                return false;
            }
            *role = Dispatch::Ranked;
            true
        });
    }

    pub(in crate::replication) fn failed(&self, site: &str) {
        if self.dispatch(site).send_if_modified(|role| {
            if *role == Dispatch::Failed {
                return false;
            }
            *role = Dispatch::Failed;
            true
        }) {
            self.announcements.schedule(site, Action::Pass);
        }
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
            || !self.may_share()
        {
            return Ok(false);
        }
        let writer = self.archive_writer()?;
        let name = site.to_string();
        let wants = blocking(move || writer.with_store(|s| s.wants(&name))).await??;
        let ended = missing.is_some_and(|(key, began)| {
            wants
                .iter()
                .any(|(w, e)| w.name == key && w.began == began && e.is_some())
        });
        let accepted = if wants.iter().any(|(_, end)| end.is_none()) {
            self.admits(1) && self.claim(site)
        } else {
            ended
        };
        if accepted {
            self.keep.written(site);
        }
        Ok(accepted)
    }

    fn claim(&self, site: &str) -> bool {
        let mut pieces = self.keep.pieces.lock().unwrap();
        let piece = pieces.entry(site.into()).or_default();
        if piece.dispatch.send_if_modified(|role| {
            if *role != Dispatch::Ranked {
                return false;
            }
            *role = Dispatch::Rebuilding {
                alongside: piece.frontier.strong_count() != 0,
            };
            true
        }) {
            self.keep.announcements.schedule(site, Action::Take);
        }
        *piece.dispatch.borrow() != Dispatch::Failed
    }

    async fn recover_site(&self, site: &str, action: Action) -> Result<()> {
        let own = self.endpoint.id();
        if action == Action::Take {
            return self
                .rebuild(site)
                .await
                .inspect_err(|_| self.keep.failed(site));
        }
        let (missing, followed) = if action == Action::FromTop {
            let writer = self.archive_writer()?;
            let name = site.to_string();
            let (wants, followed) = blocking(move || {
                writer
                    .with_store(|s| Ok::<_, io::Error>((unfinished(s, &name)?, s.following(&name))))
            })
            .await??;
            let Some(want) = wants.into_iter().next() else {
                return Ok(());
            };
            (Some((want.name, want.began)), followed)
        } else {
            (None, false)
        };
        let mut view = self.keep.view.subscribe();
        let ranks = loop {
            let matched = self.board_matched.notified();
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
        let targets = if action == Action::Pass { rest } else { &ranks };
        for &id in targets {
            if self.keep.holders(site) != ranks {
                self.keep.announcements.schedule(site, action);
                break;
            }
            if self.endpoint.is_closed() {
                break;
            }
            if id == own {
                if self.admits(1) && self.claim(site) {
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
}
