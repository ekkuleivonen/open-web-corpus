use super::{
    Replication, Reply, Request,
    protocol::{self, FrontierRequest, HANDSHAKE, MAX_METADATA, Place},
};
use anyhow::{Context, Result, ensure};
use futures::{
    StreamExt, TryStreamExt,
    stream::{self, FuturesUnordered},
};
use iroh::{
    EndpointId,
    endpoint::{Connection, SendStream},
};
use owc_crawl::{
    CrawlRequest, Ending, Pattern, Report, Update,
    frontier::{self, Address, Frontier, Handoff, Resumed},
    work::{Archive, Job, MAX_REPORT, ResultPage},
};
use owc_fetcher::{
    fetch::{CaptureClock, dispatcher_date},
    rate::Outcome,
    site,
};
use owc_store::SignedCapture;
use serde::{Deserialize, Serialize};
use std::sync::{
    Arc,
    atomic::{AtomicI64, Ordering},
};
use tokio::{
    sync::mpsc,
    time::{Instant, timeout, timeout_at},
};
use url::Url;

pub(super) type Visit = (ResultPage, SignedCapture, Outcome);

#[derive(Serialize, Deserialize)]
pub(super) struct Want {
    name: Option<String>,
    pattern: String,
    from: Option<Url>,
    limit: u64,
    hop: Hop,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
enum Hop {
    Start,
    Link(Option<[u8; 32]>),
}

#[derive(Serialize, Deserialize)]
enum Event {
    Update(Update),
    End(Result<Report, String>),
}

enum Progress<'a> {
    Here(mpsc::Sender<Update>),
    Observer(Option<mpsc::Sender<Update>>),
    Remote(&'a mut SendStream),
}

async fn send(tx: &mut SendStream, event: Event) -> Result<()> {
    let bytes = serde_json::to_vec(&event)?;
    ensure!(bytes.len() <= MAX_METADATA);
    tx.write_all(&(bytes.len() as u32).to_le_bytes()).await?;
    tx.write_all(&bytes).await?;
    Ok(())
}

impl Progress<'_> {
    async fn update(&mut self, update: Update) -> Result<()> {
        match self {
            Self::Here(tx) => tx
                .send(update)
                .await
                .map_err(|_| anyhow::anyhow!("observer disconnected")),
            Self::Remote(tx) => send(tx, Event::Update(update)).await,
            Self::Observer(slot) => {
                if let Some(tx) = slot {
                    let _ = tx.try_send(update);
                }
                Ok(())
            }
        }
    }
}

pub(super) struct Submission {
    request: CrawlRequest,
    updates: mpsc::Sender<Update>,
    done: tokio::sync::oneshot::Sender<Result<Report>>,
}

fn start(request: &CrawlRequest) -> Result<String> {
    site(
        &request
            .from
            .clone()
            .unwrap_or_else(|| request.pattern.start()),
    )
    .context("want has no site")
}

impl Replication {
    async fn site_clock(&self, site: &str) -> Result<Arc<AtomicI64>> {
        let writer = self.archive_writer()?;
        let site = site.to_owned();
        Ok(protocol::blocking(move || writer.with_store(|s| s.site_clock(&site))).await??)
    }

    pub(super) async fn register(
        &self,
        request: &CrawlRequest,
        progress: mpsc::Sender<Update>,
    ) -> Result<Report> {
        self.route_want(request, Hop::Start, &mut Progress::Here(progress))
            .await
    }

    async fn route_want(
        &self,
        request: &CrawlRequest,
        hop: Hop,
        progress: &mut Progress<'_>,
    ) -> Result<Report> {
        let name = start(request)?;
        let mut last = anyhow::anyhow!("no dispatcher for {name}");
        for dispatcher in self.keep.holders(&name) {
            let mut accepted = false;
            let result = if dispatcher == self.endpoint.id() {
                self.dispatch(request, hop, progress, &mut accepted).await
            } else {
                self.route_to(dispatcher, request, hop, progress, &mut accepted)
                    .await
            };
            match result {
                Err(error) if !accepted => last = error,
                result => return result,
            }
        }
        Err(last)
    }

    async fn route_to(
        &self,
        dispatcher: EndpointId,
        request: &CrawlRequest,
        hop: Hop,
        progress: &mut Progress<'_>,
        accepted: &mut bool,
    ) -> Result<Report> {
        let session = FrontierRequest::Want(Want {
            name: request.name.clone(),
            pattern: request.pattern.to_string(),
            from: request.from.clone(),
            limit: request.limit,
            hop,
        });
        let _place = self
            .requests
            .place(
                dispatcher,
                match hop {
                    Hop::Start => Place::Want,
                    Hop::Link(_) => Place::Link,
                },
            )
            .await;
        let (_conn, mut rx) = self
            .frontier_request(self.address(dispatcher).await, session)
            .await?;
        let mut count = 0;
        loop {
            let mut size = [0; 4];
            rx.read_exact(&mut size)
                .await
                .context("dispatcher stopped; want incomplete")?;
            let size = u32::from_le_bytes(size) as usize;
            ensure!(size <= MAX_METADATA);
            let mut bytes = vec![0; size];
            timeout(HANDSHAKE, rx.read_exact(&mut bytes)).await??;
            match serde_json::from_slice(&bytes)? {
                Event::Update(mut update) => {
                    *accepted = true;
                    match &mut update {
                        Update::Page(_) => {
                            count += 1;
                            ensure!(count <= request.limit);
                        }
                        Update::Saved {
                            local,
                            copies,
                            holders,
                            ..
                        } => {
                            ensure!(
                                matches!(hop, Hop::Start) && *copies > 0 && *copies <= *holders
                            );
                            *local = false;
                        }
                    }
                    progress.update(update).await?;
                }
                Event::End(result) => {
                    let report = result.map_err(anyhow::Error::msg)?;
                    ensure!(count <= report.captured && report.captured <= request.limit);
                    return Ok(report);
                }
            }
        }
    }

    pub(super) async fn serve_want(&self, mut tx: SendStream, want: Want) -> Result<()> {
        tx.write_all(&[1]).await?;
        let result = async {
            let request = CrawlRequest {
                name: want.name,
                pattern: Pattern::parse(&want.pattern)?,
                from: want.from,
                limit: want.limit,
            };
            self.dispatch(
                &request,
                want.hop,
                &mut Progress::Remote(&mut tx),
                &mut false,
            )
            .await
        }
        .await;
        send(&mut tx, Event::End(result.map_err(|e| e.to_string()))).await?;
        tx.finish()?;
        timeout(HANDSHAKE, tx.stopped()).await??;
        Ok(())
    }

    async fn dispatch(
        &self,
        request: &CrawlRequest,
        hop: Hop,
        progress: &mut Progress<'_>,
        accepted: &mut bool,
    ) -> Result<Report> {
        if matches!(hop, Hop::Link(_)) {
            let site = start(request)?;
            let _role = self.for_dispatch(&site).await?;
            *accepted = true;
            return self.collect_want(request, hop, progress, None).await;
        }
        let (updates, mut rx) = mpsc::channel(32);
        let (done, result) = tokio::sync::oneshot::channel();
        self.keep
            .submit
            .send(Submission {
                request: request.clone(),
                updates,
                done,
            })
            .await
            .map_err(|_| anyhow::anyhow!("dispatcher stopped"))?;
        while let Some(update) = rx.recv().await {
            *accepted = true;
            progress.update(update).await?;
        }
        result.await?
    }

    pub(super) async fn run_submission(&self, submission: Submission) {
        let Submission {
            request,
            updates,
            done,
        } = submission;
        let result = self.save_and_collect(request, updates).await;
        let _ = done.send(result);
    }

    async fn save_and_collect(
        &self,
        request: CrawlRequest,
        updates: mpsc::Sender<Update>,
    ) -> Result<Report> {
        ensure!(
            (1..=owc_crawl::CEILING).contains(&request.limit),
            "invalid want limit"
        );
        let site = start(&request)?;
        let own = self.endpoint.id();
        let _role = self.for_dispatch(&site).await?;
        let holders = self.keep.holders(&site);
        let name = request
            .name
            .clone()
            .unwrap_or_else(|| format!("{:032x}", rand::random::<u128>()));
        ensure!(!name.contains('/'), "a want name cannot contain /");
        let saved = owc_store::SavedWant {
            name: name.clone(),
            pattern: request.pattern.to_string(),
            from: request
                .from
                .clone()
                .unwrap_or_else(|| request.pattern.start())
                .to_string(),
            limit: request.limit,
            began: dispatcher_date(self.site_clock(&site).await?.as_ref()),
        };
        let _frontier = self.keep.frontier(&site)?;
        let mut receipts = self.keep.receipts(&site);
        let file = self
            .keep
            .save_record(self, owc_store::WantRecord::Start(saved.clone()))
            .await?;
        let receipt = |copies, local| Update::Saved {
            name: format!("{site}/{name}"),
            copies,
            holders: holders.len(),
            local,
        };
        let Some(file) = file else {
            let Reply::Want(original, _) = self.read_want(site.clone(), name.clone()).await? else {
                anyhow::bail!("saved want disappeared")
            };
            let others: Vec<_> = holders.iter().copied().filter(|id| *id != own).collect();
            let (wants, answered) = self.saved_copies(&others, &site, &name).await;
            let copies = wants.into_iter().filter(|(w, _)| w == &original).count();
            let _ = updates.try_send(receipt(1 + copies, answered == others.len()));
            return Ok(Report {
                captured: 0,
                ending: Ending::Existing,
            });
        };
        let _ = updates.try_send(receipt(1, true));
        self.keep.written(&site);
        let mut observer = Progress::Observer(Some(updates.clone()));
        let collect = self.run_saved(&saved, &request, &mut observer, None);
        tokio::pin!(collect);
        let mut confirmed = std::collections::BTreeSet::from([own]);
        loop {
            tokio::select! {
                biased;
                Ok(())=receipts.changed(),if confirmed.len()<holders.len()=>{
                    for (&holder,stored) in receipts.borrow_and_update().iter() {
                        if stored.id==file.id && stored.end>=file.end && holders.contains(&holder) && confirmed.insert(holder) {
                            let _ = updates.try_send(receipt(confirmed.len(),true));
                        }
                    }
                }
                result=&mut collect=>return result,
            }
        }
    }

    pub(super) async fn end_want(
        &self,
        saved: &owc_store::SavedWant,
        report: &Report,
    ) -> Result<()> {
        let site = saved.site()?;
        let name = &saved.name;
        let note = owc_store::EndNote {
            site: site.clone(),
            name: name.clone(),
            began: saved.began,
            ended: dispatcher_date(self.site_clock(&site).await?.as_ref()),
            capped: report.ending == Ending::Capped,
        };
        if self
            .keep
            .save_record(self, owc_store::WantRecord::End(note))
            .await?
            .is_some()
        {
            self.keep.finished(&site, saved);
            self.keep.written(&site);
        }
        Ok(())
    }

    pub(super) async fn resume_wants(&self, work: Vec<Resumed>) -> Result<()> {
        stream::iter(work)
            .map(Ok)
            .try_for_each_concurrent(super::routes::MAX_ROOTS, |item| async move {
                self.run_saved(
                    &item.saved,
                    &item.request,
                    &mut Progress::Observer(None),
                    Some((item.want, item.links)),
                )
                .await?;
                Ok(())
            })
            .await
    }

    async fn run_saved(
        &self,
        saved: &owc_store::SavedWant,
        request: &CrawlRequest,
        progress: &mut Progress<'_>,
        rebuilt: Option<(frontier::Want, Vec<Handoff>)>,
    ) -> Result<Report> {
        let site = saved.site()?;
        let mut role = self.keep.dispatch(&site).subscribe();
        let run = async {
            let report = self
                .collect_want(request, Hop::Start, progress, rebuilt)
                .await?;
            self.end_want(saved, &report).await?;
            Ok(report)
        };
        let stopped = async {
            while role.changed().await.is_ok() {
                if self.keep.may_write(&site, self.endpoint.id()).is_err() {
                    break;
                }
            }
        };
        let result = tokio::select! {
            biased;
            _=stopped=>anyhow::bail!("dispatcher stopped for {site}"),
            result=run=>result,
        };
        if result.is_err() && !self.keep.fail_if_writer(&site, self.endpoint.id()) {
            anyhow::bail!("dispatcher stopped for {site}");
        }
        result
    }

    async fn collect_want(
        &self,
        request: &CrawlRequest,
        hop: Hop,
        progress: &mut Progress<'_>,
        rebuilt: Option<(frontier::Want, Vec<Handoff>)>,
    ) -> Result<Report> {
        ensure!(
            matches!(hop, Hop::Start) || request.limit == 1,
            "a handed link needs one credit"
        );
        let keep = &self.keep;
        let name = start(request)?;
        let own = self.endpoint.id();
        keep.may_write(&name, own)?;
        let frontier = keep.frontier(&name)?;
        let (mut want, mut links) = match rebuilt {
            Some(pair) => pair,
            None => (
                frontier.register(request, matches!(hop, Hop::Start))?,
                Vec::new(),
            ),
        };
        let mut captured = 0;
        let mut changes = want.changes();
        let mut pending = FuturesUnordered::new();
        loop {
            if pending.is_empty() {
                for link in links.drain(..) {
                    let destination = site(&link.linked).context("link has no site")?;
                    let child = CrawlRequest {
                        name: None,
                        pattern: request.pattern.clone(),
                        from: Some(link.linked),
                        limit: 1,
                    };
                    let handoff = self.route_want(&child, Hop::Link(link.follows), progress);
                    let report = Box::pin(handoff).await.with_context(|| {
                        format!("partial want: {captured} captured; could not confirm the handoff to {destination}")
                    })?;
                    captured += report.captured;
                }
            }
            changes.borrow_and_update();
            while links.is_empty() && pending.len() < super::routes::CONTACTS {
                let Some(address) = want.next_address()? else {
                    break;
                };
                pending.push(self.collect_address(&name, &frontier, address, hop));
            }
            let Some(page) = pending.next().await else {
                if !want.waiting()? {
                    break;
                }
                changes.changed().await?;
                continue;
            };
            let page = page?;
            links.extend(want.accept(request, &page)?);
            if request.pattern.matches(&page.capture.address) {
                captured += 1;
                progress
                    .update(Update::Page(Box::new(page.capture)))
                    .await?;
            }
        }
        Ok(Report {
            captured,
            ending: if want.capped {
                Ending::Capped
            } else {
                Ending::Finished
            },
        })
    }

    async fn collect_address(
        &self,
        name: &str,
        frontier: &Frontier,
        address: Address,
        hop: Hop,
    ) -> Result<ResultPage> {
        if let Some(page) = address.previous {
            return Ok(page);
        }
        ensure!(site(&address.url).as_deref() == Some(name));
        let keep = &self.keep;
        let own = self.endpoint.id();
        keep.may_write(name, own)?;
        let job = Job {
            address: address.url,
            linked: address.linked,
            follows: match hop {
                Hop::Start => address.follows,
                Hop::Link(follows) => follows,
            },
            attempt: 1,
            crawl: String::new(),
        };
        let (mut page, signed, _) = self.visit(job).await?;
        if !address.keep && !frontier.needs_capture(&page.capture.address)? {
            page.capture.id = None;
            page.capture.archive = Archive::NotKept;
            return Ok(page);
        }
        keep.write(self, &signed).await?;
        page.capture.archive = Archive::Confirmed(own);
        Ok(page)
    }

    pub(super) async fn visit(&self, mut job: Job) -> Result<Visit> {
        let helper = self.helper.get().context("fetcher not running")?;
        let store = self.archive_writer()?;
        let keep = &self.keep;
        let name = site(&job.address).context("no site")?;
        let clock = self.site_clock(&name).await?;
        let pace = keep.pace(&name, self.policy.site_requests_per_second);
        let still_dispatcher = || keep.may_write(&name, self.endpoint.id()).is_ok();
        let candidates: Vec<_> = self
            .neighbours
            .lock()
            .unwrap()
            .direct_ids()
            .filter(|id| *id != self.endpoint.id())
            .collect();
        let mut slot = pace.start().await;
        if !candidates.is_empty() {
            let id = candidates[rand::random_range(0..candidates.len())];
            let until = Instant::now() + helper.fetch_timeout();
            let opened = timeout_at(until, async {
                let place = self.requests.place(id, Place::Borrow).await;
                let stream = self.frontier_stream(self.address(id).await).await?;
                anyhow::Ok((place, stream))
            })
            .await;
            if let Ok(Ok((place, (conn, mut tx, mut rx)))) = opened {
                ensure!(still_dispatcher(), "dispatcher changed for {name}");
                slot.lent(until);
                let lent = dispatcher_date(&clock);
                let started = Instant::now();
                let request = Request::Frontier(Box::new(FrontierRequest::Borrow(
                    Box::new(job.clone()),
                    lent,
                )));
                let address = job.address.clone();
                let reply = timeout_at(until, async move {
                    let _held = (place, conn);
                    timeout(HANDSHAKE, self.requests.send_request(&mut tx, &request)).await??;
                    let visit = Self::loan_reply(&mut rx, id, lent, started).await?;
                    if let Some((page, signed, _)) = &visit {
                        ensure!(
                            page.capture.address == address
                                && signed.record().url == address.as_str()
                                && page.capture.id == Some(signed.id())
                        );
                    }
                    anyhow::Ok(visit)
                })
                .await;
                match reply {
                    Ok(Ok(Some(visit))) => {
                        clock.fetch_max(visit.1.record().observed_at, Ordering::Relaxed);
                        slot.finish(visit.2);
                        return Ok(visit);
                    }
                    Ok(Ok(None)) => (),
                    _ => {
                        slot.lost();
                        slot = pace.start().await;
                        job.attempt += 1;
                    }
                }
            }
        }
        ensure!(still_dispatcher(), "dispatcher changed for {name}");
        let visit = helper
            .borrow(&store, job, CaptureClock::Dispatcher(clock))
            .await?;
        slot.finish(visit.2);
        Ok(visit)
    }

    pub(super) async fn loan_reply(
        rx: &mut iroh::endpoint::RecvStream,
        id: EndpointId,
        lent: i64,
        started: Instant,
    ) -> Result<Option<Visit>> {
        let mut size = [0; 4];
        rx.read_exact(&mut size).await?;
        let size = u32::from_le_bytes(size) as usize;
        if size == 0 {
            return Ok(None);
        }
        ensure!(size <= MAX_REPORT);
        let mut report = vec![0; size];
        rx.read_exact(&mut report).await?;
        let page = ResultPage::decode(&report)?;
        let mut lengths = [0; 12];
        rx.read_exact(&mut lengths).await?;
        let [record, body, feedback] = std::array::from_fn(|i| {
            u32::from_le_bytes(lengths[4 * i..4 * i + 4].try_into().unwrap()) as usize
        });
        SignedCapture::space_for(record, body)?;
        ensure!(feedback <= 256);
        let mut outcome = vec![0; feedback];
        rx.read_exact(&mut outcome).await?;
        let outcome = serde_json::from_slice(&outcome)?;
        let bytes = bytes::Bytes::from(rx.read_to_end(64 + record + body).await?);
        let received = lent.saturating_add(started.elapsed().as_nanos().try_into()?);
        ensure!(bytes.len() == 64 + record + body);
        let signed = SignedCapture::from_peer(
            id,
            bytes[64..64 + record].to_vec(),
            bytes[..64].try_into()?,
            bytes.slice(64 + record..),
            None,
        )?;
        let observed = signed.record().observed_at;
        ensure!(
            (lent..=received).contains(&observed)
                && page.capture.observed_at_millis == observed as u64 / 1_000_000,
            "capture outside loan"
        );
        Ok(Some((page, signed, outcome)))
    }

    pub(super) async fn borrow(
        &self,
        conn: Connection,
        mut tx: SendStream,
        job: Job,
        lent: i64,
        received: Instant,
    ) -> Result<()> {
        let name = site(&job.address).context("no site")?;
        let keep = &self.keep;
        let helper = self.helper.get().context("fetcher not running")?;
        let permit = self.fetching.try_lock();
        if permit.is_err()
            || !helper.ready(&name)
            || !keep.holders(&name).contains(&conn.remote_id())
            || !super::crawl::willing(&self.capacity()?)
        {
            tx.write_all(&[0; 4]).await?;
        } else {
            let store = self.archive_writer()?;
            let fetch = async {
                let clock = CaptureClock::Loan {
                    lent: std::time::UNIX_EPOCH + std::time::Duration::from_nanos(lent.try_into()?),
                    received,
                };
                let visit = helper.borrow(&store, job, clock).await?;
                #[cfg(test)]
                {
                    self.reached_gate.notify_one();
                    drop(self.reply_gate.lock().await);
                }
                anyhow::Ok(visit)
            };
            let (page, signed, outcome) = tokio::select! {
                visit = fetch => visit?,
                _ = tx.stopped() => return Ok(()),
            };
            let report = page.encode()?;
            let outcome = serde_json::to_vec(&outcome)?;
            tx.write_all(&(report.len() as u32).to_le_bytes()).await?;
            tx.write_all(&report).await?;
            for n in [signed.encoded().len(), signed.body().len(), outcome.len()] {
                tx.write_all(&(n as u32).to_le_bytes()).await?;
            }
            tx.write_all(&outcome).await?;
            tx.write_all(signed.signature()).await?;
            tx.write_all(signed.encoded()).await?;
            tx.write_all(signed.body()).await?;
        }
        tx.finish()?;
        timeout(HANDSHAKE, tx.stopped()).await??;
        Ok(())
    }
}

#[tokio::test]
async fn a_full_observer_can_catch_up() -> Result<()> {
    let (tx, mut rx) = mpsc::channel(1);
    let mut observer = Progress::Observer(Some(tx));
    let update = |copies| Update::Saved {
        name: "site/news".into(),
        copies,
        holders: 3,
        local: true,
    };
    observer.update(update(1)).await?;
    observer.update(update(2)).await?;
    assert!(matches!(rx.try_recv()?, Update::Saved { copies: 1, .. }));
    observer.update(update(3)).await?;
    assert!(matches!(rx.try_recv()?, Update::Saved { copies: 3, .. }));
    Ok(())
}
