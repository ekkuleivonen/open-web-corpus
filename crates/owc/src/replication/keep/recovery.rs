use super::*;
use owc_crawl::{CrawlRequest, Pattern};
use owc_store::SavedWant;
use tokio::sync::Notify;

#[derive(Default)]
pub(in crate::replication) struct Recovery {
    pub wake: Notify,
    pub asleep: Arc<Mutex<BTreeSet<EndpointId>>>,
    collecting: Mutex<BTreeSet<(String, String)>>,
}

pub(in crate::replication) struct Collecting<'a>(&'a Recovery, (String, String));

impl Drop for Collecting<'_> {
    fn drop(&mut self) {
        self.0.collecting.lock().unwrap().remove(&self.1);
    }
}

impl Recovery {
    pub(in crate::replication) fn enter(&self, site: &str, name: &str) -> Option<Collecting<'_>> {
        let key = (site.to_owned(), name.to_owned());
        self.collecting
            .lock()
            .unwrap()
            .insert(key.clone())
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
        let own = peer.endpoint.id();
        let mut view = self.view.subscribe();
        let mut running = stream::FuturesUnordered::new();
        let mut watching = stream::FuturesUnordered::new();
        let mut watched = BTreeSet::new();
        self.recovery.wake.notify_one();
        loop {
            tokio::select! {
                Some(())=running.next()=>(),
                Some(id)=watching.next()=>{
                    watched.remove(&id);
                    self.recovery.asleep.lock().unwrap().insert(id);
                    self.recovery.wake.notify_one();
                }
                Ok(())=view.changed()=>{
                    self.recovery.wake.notify_one();
                }
                _=self.recovery.wake.notified()=>{
                    if peer.helper.get().is_none(){continue;}
                    let wants=match self.open_wants(peer).await {Ok(wants)=>wants,Err(e)=>{eprintln!("owc: reading saved wants: {e}");continue;}};
                    for want in wants {
                        let Ok(site)=want.site() else {continue};
                        let Ok(first)=self.dispatcher(&site) else {continue};
                        if first!=own {
                            if watched.insert(first) {watching.push(peer.watch_dispatcher(first));}
                        } else if let Some(guard)=self.recovery.enter(&site,&want.name) {
                            running.push(async move {
                                let _guard=guard;
                                if let Err(error)=peer.resume_want(want).await {eprintln!("owc: resuming {site}: {error}");}
                            });
                        }
                    }
                }
            }
        }
    }
}

impl Replication {
    async fn watch_dispatcher(&self, id: EndpointId) -> EndpointId {
        if let Ok((conn, mut rx)) = self.begin(self.address(id).await, &Session::Watch).await {
            let mut byte = [0];
            if matches!(
                timeout(HANDSHAKE, rx.read_exact(&mut byte)).await,
                Ok(Ok(_))
            ) {
                conn.closed().await;
            }
        }
        id
    }

    async fn resume_want(&self, want: SavedWant) -> Result<()> {
        let site = want.site()?;
        let writer = self.archive_writer()?;
        let request = CrawlRequest {
            name: Some(want.name.clone()),
            pattern: Pattern::parse(&want.pattern)?,
            from: Some(want.from.parse()?),
            limit: want.limit,
        };
        let mut changes = writer.readers().changes();
        let part = owc_store::Part::whole_site(&site);
        let guard = writer.readers().enter();
        let (files, until) = loop {
            changes.borrow_and_update();
            self.keep.may_write(&site, self.endpoint.id())?;
            writer.readers().check_rows().map_err(anyhow::Error::msg)?;
            let path = self.dir.clone();
            let part = part.clone();
            let pin = guard.clone();
            let ready = blocking(move || -> Result<_> {
                let (view, read) = owc_store::ReadView::open(&path, part, Some(&pin))?;
                if view.committed != view.ready {
                    return Ok(None);
                }
                read.check()?;
                let deadline = std::time::Instant::now()
                    + owc_query::QueryLimits::of_this_machine()
                        .map_err(anyhow::Error::msg)?
                        .time;
                Ok(Some((read.ready_files(&pin, deadline)?, deadline)))
            })
            .await??;
            if let Some(files) = ready {
                break files;
            }
            changes.changed().await?;
        };
        let sql = format!(
            "SELECT c.url, c.capture_id, c.redirect_url, c.flagged, l.target_url, d.parse_error FROM captures c LEFT JOIN links l USING (capture_id) LEFT JOIN documents d USING (capture_id) WHERE c.observed_at >= to_timestamp_nanos({})",
            want.began
        );
        let limits = owc_query::QueryLimits::of_this_machine().map_err(anyhow::Error::msg)?;
        let mut rows = owc_query::ask_snapshot(vec![files], &sql, limits, until.into(), guard)
            .await
            .map_err(anyhow::Error::msg)?;
        let mut kept = std::collections::HashSet::new();
        let mut links = Vec::new();
        let mut flagged = false;
        while let Some(batch) = rows.next_rows().await {
            for row in batch.map_err(anyhow::Error::msg)? {
                use owc_query::Value::*;
                let [
                    Text(address),
                    Text(id),
                    redirect,
                    Boolean(failed),
                    link,
                    problem,
                ] = row.as_slice()
                else {
                    anyhow::bail!("incomplete capture rows")
                };
                let url = address.parse()?;
                if !request.pattern.matches(&url) {
                    continue;
                }
                ensure!(matches!(problem, Null), "incomplete links for {address}");
                if Some(&url) == request.from.as_ref() {
                    flagged |= *failed;
                }
                kept.insert(url);
                if let Text(target) = redirect {
                    let mut follows = [0; 32];
                    for (byte, pair) in follows.iter_mut().zip(id.as_bytes().as_chunks::<2>().0) {
                        *byte = u8::from_str_radix(std::str::from_utf8(pair)?, 16)?;
                    }
                    links.push((target.parse()?, Some(follows)));
                }
                if let Text(target) = link {
                    links.push((target.parse()?, None));
                }
            }
        }
        drop(rows);
        if writer
            .with_store(|s| s.wants(&site))?
            .iter()
            .any(|(w, n)| w == &want && n.is_some())
        {
            return Ok(());
        }
        self.keep.may_write(&site, self.endpoint.id())?;
        let mut queue = self.keep.frontier(&site)?.register(&request, true)?;
        let handoffs = queue.rebuild(&request, kept, flagged, links)?;
        self.helper
            .get()
            .context("fetcher not running")?
            .logs()
            .write(
                owc_logs::Line::new("resuming want")
                    .text("site", site)
                    .text("name", &want.name),
            );
        self.continue_want(&request, want, queue, handoffs).await
    }
}
