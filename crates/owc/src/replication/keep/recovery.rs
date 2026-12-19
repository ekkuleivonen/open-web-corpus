use super::*;
use iroh::endpoint::RecvStream;
use owc_crawl::{CrawlRequest, Pattern};
use owc_store::SavedWant;
use tokio::sync::Notify;

pub(super) type Skipped = BTreeMap<String, Vec<EndpointId>>;

#[derive(Default)]
pub(in crate::replication) struct Recovery {
    pub wake: Notify,
    pub board_checked: Notify,
    pub failed: Notify,
    pub(super) skipped: watch::Sender<Skipped>,
    pub(super) recheck: Notify,
    #[cfg(test)]
    pub watching: watch::Sender<Option<Connection>>,
    incomplete: Mutex<BTreeSet<(String, i64)>>,
    collecting: watch::Sender<BTreeSet<(String, String)>>,
}

pub(in crate::replication) struct Collecting<'a>(&'a Recovery, (String, String));

impl Drop for Collecting<'_> {
    fn drop(&mut self) {
        self.0.collecting.send_modify(|active| {
            active.remove(&self.1);
        });
    }
}

impl Recovery {
    pub(in crate::replication) fn incomplete(&self, want: &SavedWant) -> bool {
        self.incomplete
            .lock()
            .unwrap()
            .contains(&(want.name.clone(), want.began))
    }

    pub(in crate::replication) fn enter(&self, site: &str, name: &str) -> Option<Collecting<'_>> {
        let key = (site.to_owned(), name.to_owned());
        self.collecting
            .send_if_modified(|active| active.insert(key.clone()))
            .then(|| Collecting(self, key))
    }
}

impl Keep {
    async fn open_wants(&self, peer: &Replication) -> Result<Vec<SavedWant>> {
        let writer = peer.archive_writer()?;
        let parts = writer.with_store(|s| s.parts());
        let own = peer.endpoint.id();
        let mut wants = Vec::new();
        for part in parts {
            let site = part.site;
            let Some(first) = self.holders(&site).first().copied() else {
                continue;
            };
            let store = writer.clone();
            let displaced = first != own && self.dispatcher(&site).ok() != Some(own);
            let holding = self.holders(&site).contains(&own);
            let key = site.clone();
            let (sealed, records) = blocking(move || {
                store.with_store(|s| -> Result<_> {
                    let sealed = displaced && !s.following(&key) && s.open_archive(&key).is_some();
                    if sealed {
                        s.seal_site(&key)?;
                    }
                    Ok((sealed, if holding { s.wants(&key)? } else { Vec::new() }))
                })
            })
            .await??;
            if sealed {
                self.changed(&site);
            }
            wants.extend(
                records
                    .into_iter()
                    .filter_map(|(want, end)| end.is_none().then_some(want)),
            );
        }
        Ok(wants)
    }

    pub(super) async fn recover(&self, peer: &Replication) {
        if peer.own_peer_report().is_some() {
            self.recovery.board_checked.notified().await;
        }
        let own = peer.endpoint.id();
        let mut view = self.view.subscribe();
        let mut running = stream::FuturesUnordered::new();
        let mut pending = std::collections::VecDeque::<SavedWant>::new();
        let mut retry = false;
        let mut changes: Option<watch::Receiver<()>> = None;
        let mut watching = stream::FuturesUnordered::new();
        let mut watched = BTreeMap::new();
        self.recovery.wake.notify_one();
        loop {
            while running.len() < super::super::routes::MAX_ROOTS
                && let Some(want) = pending.pop_front()
            {
                let Ok(site) = want.site() else { continue };
                if self.dispatcher(&site).ok() != Some(own) {
                    continue;
                }
                if let Some(guard) = self.recovery.enter(&site, &want.name) {
                    self.changed(&site);
                    running.push(async move {
                        let _guard = guard;
                        let result = tokio::select! {
                            result=peer.resume_want(want)=>result,
                            _=self.displaced(&site,own)=>return,
                        };
                        if let Err(error) = result {
                            eprintln!("owc: resuming {site}: {error}");
                            self.recovery.failed.notify_one();
                        }
                    });
                }
            }
            tokio::select! {
                Some(())=running.next()=>(),
                _=self.recovery.failed.notified()=>retry=true,
                Ok(())=async {changes.as_mut().unwrap().changed().await}, if retry && changes.is_some()=>{
                    retry=false;
                    self.recovery.wake.notify_one();
                }
                Some(_)=watching.next()=>(),
                Ok(())=view.changed()=>{
                    self.recovery.recheck.notify_waiters();
                    self.recovery.wake.notify_one();
                }
                _=self.recovery.wake.notified()=>{
                    if peer.endpoint.is_closed(){return;}
                    if peer.helper.get().is_none(){continue;}
                    if let Ok(writer)=peer.archive_writer(){changes=Some(writer.readers().changes());}
                    pending.clear();
                    let wants=match self.open_wants(peer).await {Ok(wants)=>wants,Err(e)=>{eprintln!("owc: reading saved wants: {e}");continue;}};
                    let mut needed=BTreeSet::new();
                    for want in wants {
                        let Ok(site)=want.site() else {continue};
                        if self.holders(&site).first()!=Some(&own) {
                            needed.insert(site.clone());
                            watched.entry(site.clone()).or_insert_with(|| {
                                let (connection,stop)=futures::future::abortable(peer.watch_dispatcher(site.clone()));
                                watching.push(connection);
                                stop
                            });
                        }
                        pending.push_back(want);
                    }
                    self.recovery.skipped.send_if_modified(|sites| {
                        let before=sites.len();
                        sites.retain(|site,_|needed.contains(site));
                        before!=sites.len()
                    });
                    watched.retain(|id,stop| {
                        if needed.contains(id) {return true;}
                        stop.abort();
                        false
                    });
                }
            }
        }
    }

    async fn displaced(&self, site: &str, own: EndpointId) {
        let mut view = self.view.subscribe();
        let mut answers = self.recovery.skipped.subscribe();
        while self.dispatcher(site).ok() == Some(own) {
            tokio::select! {_=view.changed()=>(),_=answers.changed()=>()}
        }
    }
}

impl Replication {
    pub(in crate::replication) async fn serve_dispatching(
        &self,
        mut tx: SendStream,
        site: String,
    ) -> Result<()> {
        let mut work = self.keep.recovery.collecting.subscribe();
        let active = |set: &BTreeSet<(String, String)>| set.iter().any(|(s, _)| s == &site);
        let own = self.endpoint.id();
        let yes = !self.endpoint.is_closed()
            && self.helper.get().is_some()
            && self.archive_writer().is_ok()
            && self.keep.dispatcher(&site).ok() == Some(own)
            && active(&work.borrow_and_update());
        timeout(HANDSHAKE, tx.write_all(&[u8::from(yes)])).await??;
        if yes {
            tokio::select! {
                _=tx.stopped()=>return Ok(()),
                _=self.keep.displaced(&site,own)=>(),
                _=work.wait_for(|set|!active(set))=>(),
            }
        }
        tx.finish()?;
        timeout(HANDSHAKE, tx.stopped()).await??;
        Ok(())
    }

    async fn ask_ahead(&self, site: &str) -> (Vec<EndpointId>, Option<(Connection, RecvStream)>) {
        let mut skipped = Vec::new();
        let mut answer = None;
        for id in self.keep.holders(site) {
            if id == self.endpoint.id() {
                break;
            }
            if let Ok(stream) = self
                .begin(self.address(id).await, &Session::Watch(site.to_owned()))
                .await
            {
                answer = Some(stream);
                break;
            }
            skipped.push(id);
        }
        (skipped, answer)
    }

    async fn watch_dispatcher(&self, site: String) {
        let recovery = &self.keep.recovery;
        loop {
            let recheck = recovery.recheck.notified();
            let (skipped, answer) = self.ask_ahead(&site).await;
            if recovery.skipped.send_if_modified(|sites| {
                if sites
                    .get(&site)
                    .is_some_and(|previous| *previous == skipped)
                {
                    return false;
                }
                sites.insert(site.clone(), skipped);
                true
            }) {
                recovery.wake.notify_one();
            }
            if let Some((_conn, mut rx)) = answer {
                #[cfg(test)]
                recovery.watching.send_replace(Some(_conn.clone()));
                tokio::select! {_=recheck=>(),_=rx.read_to_end(0)=>()}
            } else {
                recheck.await;
            }
        }
    }

    async fn resume_want(&self, want: SavedWant) -> Result<()> {
        let started = Instant::now();
        let site = want.site()?;
        let ahead: Vec<_> = self
            .keep
            .holders(&site)
            .into_iter()
            .take_while(|id| *id != self.endpoint.id())
            .collect();
        let (copies, answered) = self.saved_copies(&ahead, &site, &want.name).await;
        if copies
            .iter()
            .any(|(other, note)| other == &want && note.is_some())
        {
            return Ok(());
        }
        let checked = Instant::now();
        let writer = self.archive_writer()?;
        let request = CrawlRequest {
            name: Some(want.name.clone()),
            pattern: Pattern::parse(&want.pattern)?,
            from: Some(want.from.parse()?),
            limit: want.limit,
        };
        let key = (want.name.clone(), want.began);
        let mut changes = writer.readers().changes();
        let mut parts = vec![owc_store::Part::whole_site(&site)];
        parts.extend(writer.with_store(|s| s.parts()).into_iter().filter(|part| {
            part.site != site
                && request.pattern.may_match_site(&part.site)
                && self.keep.holders(&part.site).contains(&self.endpoint.id())
        }));
        let path = self.dir.clone();
        let targets = blocking(move || {
            parts
                .into_iter()
                .map(|part| {
                    let (view, _) = owc_store::ReadView::open(&path, part, None)?;
                    Ok((view.part, view.committed))
                })
                .collect::<io::Result<Vec<_>>>()
        })
        .await??;
        let (files, until, guard) = loop {
            let guard = writer.readers().enter();
            changes.borrow_and_update();
            ensure!(!self.endpoint.is_closed(), "peer stopped");
            self.keep.may_write(&site, self.endpoint.id())?;
            writer.readers().check_rows().map_err(anyhow::Error::msg)?;
            let path = self.dir.clone();
            let targets = targets.clone();
            let pin = guard.clone();
            let ready = blocking(move || -> Result<_> {
                let deadline = std::time::Instant::now()
                    + owc_query::QueryLimits::of_this_machine()
                        .map_err(anyhow::Error::msg)?
                        .time;
                let mut files = Vec::new();
                for (part, target) in targets {
                    let (view, read) = owc_store::ReadView::open(&path, part, Some(&pin))?;
                    if view.ready < target {
                        return Ok(None);
                    }
                    read.check()?;
                    files.push(read.ready_files(&pin, deadline)?);
                }
                Ok(Some((files, deadline)))
            })
            .await??;
            if let Some((files, until)) = ready {
                break (files, until, guard);
            }
            drop(guard);
            changes.changed().await?;
        };
        let indexed = Instant::now();
        let mut queue = self.keep.frontier(&site)?.register(&request, true)?;
        let limits = owc_query::QueryLimits::of_this_machine().map_err(anyhow::Error::msg)?;
        let sql = format!(
            "SELECT c.url, c.flagged, d.parse_error FROM captures c LEFT JOIN documents d USING (capture_id) WHERE c.observed_at >= to_timestamp_nanos({})",
            want.began
        );
        let starting = files[0].clone();
        let mut rows = owc_query::ask_snapshot(files, &sql, limits, until.into(), guard.clone())
            .await
            .map_err(anyhow::Error::msg)?;
        let mut flagged = false;
        use owc_query::Value::*;
        while let Some(batch) = rows.next_rows().await {
            let mut kept = Vec::new();
            for row in batch.map_err(anyhow::Error::msg)? {
                let [Text(address), Boolean(failed), problem] = row.as_slice() else {
                    anyhow::bail!("incomplete capture rows")
                };
                let url = address.parse()?;
                if !request.pattern.matches(&url) {
                    continue;
                }
                if !matches!(problem, Null) && owc_fetcher::site(&url).as_ref() == Some(&site) {
                    self.keep.recovery.incomplete.lock().unwrap().insert(key);
                    anyhow::bail!("incomplete links for {address}");
                }
                if Some(&url) == request.from.as_ref() {
                    flagged |= *failed;
                }
                kept.push(url);
            }
            queue.mark_kept(kept)?;
        }
        drop(rows);
        self.keep.recovery.incomplete.lock().unwrap().remove(&key);
        let mut handoffs = queue.restart(&request, flagged)?;
        let sql = format!(
            "SELECT c.url, c.capture_id, c.redirect_url, l.target_url FROM captures c LEFT JOIN links l USING (capture_id) WHERE c.observed_at >= to_timestamp_nanos({}) ORDER BY c.observed_at, c.capture_id, l.node_index",
            want.began
        );
        let mut rows = owc_query::ask_snapshot(vec![starting], &sql, limits, until.into(), guard)
            .await
            .map_err(anyhow::Error::msg)?;
        while let Some(batch) = rows.next_rows().await {
            let mut links = Vec::new();
            for row in batch.map_err(anyhow::Error::msg)? {
                let [Text(address), Text(id), redirect, link] = row.as_slice() else {
                    anyhow::bail!("incomplete link rows")
                };
                if !request.pattern.matches(&address.parse()?) {
                    continue;
                }
                if let Text(target) = redirect {
                    let follows = *id.parse::<iroh_blobs::Hash>()?.as_bytes();
                    links.push((target.parse()?, Some(follows)));
                }
                if let Text(target) = link {
                    links.push((target.parse()?, None));
                }
            }
            handoffs.extend(queue.replay(&request, links)?);
        }
        drop(rows);
        if writer
            .with_store(|s| s.wants(&site))?
            .iter()
            .any(|(w, n)| w == &want && n.is_some())
        {
            return Ok(());
        }
        ensure!(!self.endpoint.is_closed(), "peer stopped");
        if answered > 0
            && let (skipped, Some(_)) = self.ask_ahead(&site).await
        {
            self.keep.recovery.skipped.send_modify(|sites| {
                sites.insert(site.clone(), skipped);
            });
            self.keep.recovery.recheck.notify_waiters();
            return Ok(());
        }
        self.keep.may_write(&site, self.endpoint.id())?;
        self.helper
            .get()
            .context("fetcher not running")?
            .logs()
            .write(
                owc_logs::Line::new("resuming want")
                    .text("site", site)
                    .text("name", &want.name)
                    .millis("checking_end_ms", checked - started)
                    .millis("tables_ms", indexed - checked)
                    .millis("rebuilding_ms", indexed.elapsed()),
            );
        self.continue_want(&request, want, queue, handoffs).await
    }
}
