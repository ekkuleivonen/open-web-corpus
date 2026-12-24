use super::{
    Replication, Request,
    dispatch::{Crawl as DispatchState, Pending, RankingChanged},
    protocol::{FrontierRequest, HANDSHAKE, MAX_METADATA, Place},
};
use anyhow::{Context, Result, ensure};
use futures::{StreamExt, stream::FuturesUnordered};
use iroh::{
    EndpointId,
    endpoint::{Connection, RecvStream, SendStream},
};
use iroh_util::connection_pool::ConnectionRef;
use owc_crawl::{
    CrawlRequest, Ending, Pattern, Report, Update,
    frontier::{Address, Frontier, Handoff},
    work::{Archive, Job, MAX_REPORT, ResultPage},
};
use owc_fetcher::{
    fetch::{CaptureClock, dispatcher_date},
    rate::Outcome,
    site,
};
use owc_store::SignedCapture;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    time::Duration,
};
use tokio::{
    sync::{OwnedSemaphorePermit, mpsc},
    time::{Instant, timeout, timeout_at},
};
use url::Url;

pub(super) type Visit = (ResultPage, SignedCapture, Outcome);

const LOAN_BUSY: u32 = 0;
const LOAN_REFUSED: u32 = u32::MAX;
const MAX_ATTEMPTS: u64 = 16;
const INITIAL_BACKOFF: Duration = Duration::from_millis(25);
const MAX_BACKOFF: Duration = Duration::from_secs(1);

enum Fetcher {
    Own(usize),
    Peer(OwnedSemaphorePermit, ConnectionRef, SendStream, RecvStream),
}

#[derive(Default)]
pub(super) struct Lending {
    stopped: AtomicBool,
    loans: AtomicUsize,
}

impl Lending {
    fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Relaxed)
    }

    fn lend(&self) -> Loan<'_> {
        self.loans.fetch_add(1, Ordering::Relaxed);
        Loan(self)
    }

    fn all_returned(&self) -> bool {
        self.loans.load(Ordering::Relaxed) == 0
    }
}

struct Loan<'a>(&'a Lending);

impl Drop for Loan<'_> {
    fn drop(&mut self) {
        self.0.loans.fetch_sub(1, Ordering::Relaxed);
    }
}

pub(super) enum LoanReply {
    Done(Box<ResultPage>, Outcome),
    Busy,
    Refused,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Crawl {
    pattern: String,
    from: Option<Url>,
    limit: u64,
    hop: Hop,
}

#[derive(Clone, Serialize, Deserialize)]
enum Hop {
    Start {
        name: String,
        began: i64,
    },
    Link {
        follows: Option<[u8; 32]>,
        crawl: String,
    },
}

impl Hop {
    fn crawl(&self) -> &str {
        match self {
            Hop::Start { name, .. } => name,
            Hop::Link { crawl, .. } => crawl,
        }
    }
}

#[derive(Serialize, Deserialize)]
enum Event {
    Update(Update),
    End(Result<Report, String>),
}

enum Progress<'a> {
    Here(&'a Replication, owc_store::SavedCrawl, mpsc::Sender<Update>),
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
            Self::Here(peer, crawl, tx) => {
                if let Update::Saved { name, .. } = &update {
                    let site = crawl.site()?;
                    ensure!(*name == format!("{site}/{}", crawl.name));
                    peer.remember_start(&site, crawl)
                        .await
                        .map_err(|error| {
                            anyhow::anyhow!(
                                "crawl {name} saved but could not add it to the fleet’s crawl list: {error}"
                            )
                        })?;
                }
                tx.send(update)
                    .await
                    .map_err(|_| anyhow::anyhow!("observer disconnected"))
            }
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
    name: String,
    began: i64,
    updates: mpsc::Sender<Update>,
    done: tokio::sync::oneshot::Sender<Result<Report>>,
}

fn saved_crawl(request: &CrawlRequest, name: &str, began: i64) -> owc_store::SavedCrawl {
    owc_store::SavedCrawl {
        name: name.to_owned(),
        pattern: request.pattern.to_string(),
        from: request.starting_address().to_string(),
        limit: request.limit,
        began,
    }
}

fn start(request: &CrawlRequest) -> Result<String> {
    site(&request.starting_address()).context("crawl has no site")
}

pub(super) struct Running<'a>(&'a Replication, (String, String));
impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.dispatch.active.lock().unwrap().remove(&self.1);
    }
}

impl Replication {
    pub(super) fn claim(&self, site: &str, name: &str) -> Option<Running<'_>> {
        let key = (site.to_string(), name.to_string());
        let mut active = self.dispatch.active.lock().unwrap();
        let std::collections::btree_map::Entry::Vacant(entry) = active.entry(key.clone()) else {
            return None;
        };
        entry.insert(None);
        Some(Running(self, key))
    }
    pub(super) async fn register(
        &self,
        request: &CrawlRequest,
        progress: mpsc::Sender<Update>,
    ) -> Result<Report> {
        ensure!(
            (1..=owc_crawl::CEILING).contains(&request.limit),
            "invalid crawl limit"
        );
        let site = start(request)?;
        let name = format!("{:032x}", rand::random::<u128>());
        let began = dispatcher_date(&self.keep.clock(&site));
        let crawl = saved_crawl(request, &name, began);
        self.route_crawl(
            request,
            Hop::Start { name, began },
            &mut Progress::Here(self, crawl, progress),
        )
        .await
    }

    async fn route_crawl(
        &self,
        request: &CrawlRequest,
        hop: Hop,
        progress: &mut Progress<'_>,
    ) -> Result<Report> {
        let name = start(request)?;
        let mut last = anyhow::anyhow!("no dispatcher for {name}");
        for dispatcher in self.keep.dispatchers(&name) {
            let mut accepted = false;
            let result = if dispatcher == self.endpoint.id() {
                self.dispatch(request, &hop, progress, &mut accepted).await
            } else {
                self.route_to(dispatcher, request, hop.clone(), progress, &mut accepted)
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
        let is_start = matches!(hop, Hop::Start { .. });
        let place = if is_start { Place::Crawl } else { Place::Link };
        let session = FrontierRequest::Crawl(Crawl {
            pattern: request.pattern.to_string(),
            from: request.from.clone(),
            limit: request.limit,
            hop,
        });
        let _place = self.requests.place(dispatcher, place).await;
        let (_conn, mut rx) = self
            .frontier_request(self.address(dispatcher).await, session)
            .await
            .map_err(|error| {
                let message = format!(
                    "the dispatcher for {} did not answer ({error})",
                    start(request).unwrap_or_default()
                );
                error.context(message)
            })?;
        let mut count = 0;
        loop {
            let mut size = [0; 4];
            rx.read_exact(&mut size)
                .await
                .context("dispatcher stopped; crawl incomplete")?;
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
                            ensure!(is_start && *copies > 0 && *copies <= *holders);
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

    pub(super) async fn serve_crawl(&self, mut tx: SendStream, crawl: Crawl) -> Result<()> {
        tx.write_all(&[1]).await?;
        let result = async {
            let request = CrawlRequest {
                pattern: Pattern::parse(&crawl.pattern)?,
                from: crawl.from,
                limit: crawl.limit,
            };
            self.dispatch(
                &request,
                &crawl.hop,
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
        hop: &Hop,
        progress: &mut Progress<'_>,
        accepted: &mut bool,
    ) -> Result<Report> {
        ensure!(self.helper.get().is_some(), "dispatcher unavailable");
        let Hop::Start { name, began } = hop else {
            let site = start(request)?;
            ensure!(request.limit == 1, "a handed link needs one credit");
            self.dispatch_job(&site, 1).await?;
            let report = self
                .collect_crawl(request, hop, progress, None, accepted)
                .await?
                .context("link handed back")?;
            return Ok(report);
        };
        let (updates, mut rx) = mpsc::channel(32);
        let (done, result) = tokio::sync::oneshot::channel();
        self.keep
            .submit
            .send(Submission {
                request: request.clone(),
                name: name.clone(),
                began: *began,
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
            name,
            began,
            updates,
            done,
        } = submission;
        let crawl = name.clone();
        let result = self.save_and_collect(request, name, began, updates).await;
        match &result {
            Ok(report) => tracing::info!(
                %crawl,
                captured = report.captured,
                ending = ?report.ending,
                "crawl ended"
            ),
            Err(error) => tracing::warn!(%crawl, error = format!("{error:#}"), "crawl stopped"),
        }
        let _ = done.send(result);
    }

    async fn save_and_collect(
        &self,
        request: CrawlRequest,
        name: String,
        began: i64,
        updates: mpsc::Sender<Update>,
    ) -> Result<Report> {
        let site = start(&request)?;
        ensure!(
            name.len() == 32
                && name.bytes().all(|b| b.is_ascii_hexdigit())
                && (1..=owc_crawl::CEILING).contains(&request.limit)
        );
        let saved = saved_crawl(&request, &name, began);
        let running = self.claim(&site, &name).context("crawl already running")?;
        ensure!(
            self.local_dispatch(&site, &name).await?.is_none(),
            "crawl already exists"
        );
        let state = self.save_dispatch(&self.new_dispatch(saved)).await?;
        tracing::info!(
            %site,
            crawl = %name,
            pattern = %request.pattern,
            limit = request.limit,
            "crawl saved"
        );
        let _ = updates.try_send(Update::Saved {
            name: format!("{site}/{name}"),
            copies: 1,
            holders: self.keep.dispatchers(&site).len(),
            local: true,
        });
        self.dispatch
            .active
            .lock()
            .unwrap()
            .insert(running.1.clone(), updates.clone().try_reserve_owned().ok());
        let result = self
            .collect_crawl(
                &request,
                &Hop::Start {
                    name: name.clone(),
                    began,
                },
                &mut Progress::Observer(Some(updates)),
                Some(state),
                &mut true,
            )
            .await;
        drop(running);
        if let Some(report) = result? {
            return Ok(report);
        }
        loop {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let (state, answered, ..) = self.dispatch_coverage(&site, &name).await?;
            ensure!(
                answered > 0 || !self.keep.dispatchers(&site).is_empty(),
                "Crawl paused: no dispatcher is available. Its saved progress resumes when one returns."
            );
            if let Some(state) = state
                && let Some(note) = state.end
            {
                return Ok(Report {
                    captured: state.checkpoint.matched,
                    ending: if note.capped {
                        Ending::Capped
                    } else {
                        Ending::Finished
                    },
                });
            }
        }
    }

    pub(super) async fn recover_dispatch(&self, site: &str, name: &str) -> Result<()> {
        let Some((state, _running)) = self.resume_dispatch(site, name).await? else {
            return Ok(());
        };
        tracing::info!(%site, crawl = %name, "crawl resumed");
        self.dispatch_job(site, state.footprint()?.0).await?;
        if self.local_dispatch(site, name).await?.as_ref() != Some(&state) {
            return Ok(());
        }
        let request = CrawlRequest {
            pattern: Pattern::parse(&state.crawl.pattern)?,
            from: Some(state.crawl.from.parse()?),
            limit: state.crawl.limit,
        };
        let hop = Hop::Start {
            name: name.to_owned(),
            began: state.crawl.began,
        };
        self.collect_crawl(
            &request,
            &hop,
            &mut Progress::Observer(None),
            Some(state),
            &mut true,
        )
        .await?;
        Ok(())
    }

    async fn collect_crawl(
        &self,
        request: &CrawlRequest,
        hop: &Hop,
        progress: &mut Progress<'_>,
        mut state: Option<DispatchState>,
        accepted: &mut bool,
    ) -> Result<Option<Report>> {
        let name = start(request)?;
        let frontier = self.keep.frontier(&name)?;
        let mut registration = frontier.register(request, matches!(hop, Hop::Start { .. }))?;
        let mut links = std::collections::VecDeque::new();
        let mut captured = 0;
        let clock = self.keep.clock(&name);
        let pace = self.keep.pace(&name, self.policy.site_requests_per_second);
        if let Some(state) = &state {
            let c = &state.checkpoint;
            clock.fetch_max(c.clock.max(state.crawl.began), Ordering::Relaxed);
            if c.clock != 0 {
                pace.restore(c.next_at, c.interval_micros, &c.recent, &c.releases);
                captured = c.matched;
                registration.capped = c.capped;
                links = registration
                    .restore(
                        request,
                        c.visited.keys(),
                        captured,
                        c.pending.iter().map(|p| Handoff {
                            jump: p.jump,
                            linked: p.linked.clone(),
                            keep: p.keep,
                            follows: p.follows.map(|h| *h.as_bytes()),
                        }),
                    )?
                    .into();
            }
        }
        let mut changes = registration.changes();
        let mut board = self.keep.board_view();
        let parallel =
            super::routes::CONTACTS.min(self.policy.site_requests_per_second.get() as usize);
        let lending = Lending::default();
        let mut pending = FuturesUnordered::new();
        let mut dirty = false;
        let mut flush = Instant::now() + Duration::from_millis(50);
        loop {
            changes.borrow_and_update();
            while !lending.stopped() && links.is_empty() && pending.len() < parallel {
                let Some(address) = registration.next_address()? else {
                    break;
                };
                pending.push(self.collect_address(&name, &frontier, address, hop, &lending));
            }
            let done = !lending.stopped()
                && pending.is_empty()
                && links.is_empty()
                && !registration.waiting()?;
            if let Some(dispatch) = &mut state
                && (lending.all_returned() || !lending.stopped())
                && (done
                    || lending.stopped()
                    || Instant::now() >= flush
                    || (dirty && pending.is_empty() && !links.is_empty()))
            {
                let save = dirty || done;
                let checkpoint = |dispatch: &mut DispatchState| -> Result<()> {
                    let c = &mut dispatch.checkpoint;
                    c.matched = captured;
                    c.capped = registration.capped;
                    c.clock = dispatcher_date(&clock);
                    (c.next_at, c.interval_micros, c.recent, c.releases) = pace.snapshot();
                    c.pending = links
                        .iter()
                        .chain(registration.pending()?.iter())
                        .map(|link| Pending {
                            linked: link.linked.clone(),
                            jump: link.jump,
                            keep: link.keep,
                            follows: link.follows.map(Into::into),
                        })
                        .collect();
                    if done {
                        dispatch.end = Some(owc_store::EndNote {
                            site: name.clone(),
                            name: dispatch.crawl.name.clone(),
                            began: dispatch.crawl.began,
                            ended: c.clock,
                            capped: registration.capped,
                        });
                    }
                    Ok(())
                };
                if save {
                    checkpoint(dispatch)?;
                }
                loop {
                    let ranks = self.keep.dispatchers(&name);
                    let leads = !lending.stopped()
                        && (ranks.first() == Some(&self.endpoint.id())
                            || self
                                .dispatch_job(&name, dispatch.footprint()?.0)
                                .await
                                .is_ok());
                    if !leads && !lending.all_returned() {
                        lending.stopped.store(true, Ordering::Relaxed);
                        break;
                    }
                    let saved = if !leads {
                        if !save {
                            checkpoint(dispatch)?;
                        }
                        self.hand_back_dispatch(dispatch, &ranks).await
                    } else if save {
                        self.commit_dispatch(dispatch, &ranks).await
                    } else {
                        break;
                    };
                    match saved {
                        Err(error) if error.is::<RankingChanged>() => continue,
                        saved => *dispatch = saved?,
                    }
                    if !leads {
                        return Ok(None);
                    }
                    dirty = false;
                    break;
                }
                flush = Instant::now() + Duration::from_millis(50);
            }
            if done {
                break;
            }
            if pending.is_empty()
                && let Some(link) = links.front()
            {
                let destination = site(&link.linked).context("link has no site")?;
                let child = CrawlRequest {
                    pattern: request.pattern.clone(),
                    from: Some(link.linked.clone()),
                    limit: 1,
                };
                let handoff = self.route_crawl(
                    &child,
                    Hop::Link {
                        follows: link.follows,
                        crawl: hop.crawl().to_owned(),
                    },
                    progress,
                );
                let report = Box::pin(handoff).await.with_context(|| {
                    format!("partial crawl: {captured} captured; could not confirm the handoff to {destination}")
                })?;
                captured += report.captured;
                if let Some(state) = &mut state {
                    state
                        .checkpoint
                        .visited
                        .insert(owc_parse::normal_form(&link.linked).to_string(), None);
                }
                links.pop_front();
                dirty = true;
                continue;
            }
            let page = tokio::select! {
                biased;
                _ = tokio::time::sleep_until(flush), if state.is_some() && !lending.stopped() => continue,
                _ = board.changed(), if state.is_some() && !lending.stopped() => {
                    if !self.keep.dispatchers(&name).contains(&self.endpoint.id()) {
                        flush = Instant::now();
                    }
                    continue;
                }
                _ = changes.changed(), if pending.is_empty() => continue,
                Some(page) = pending.next() => page,
            };
            let page = match page {
                Err(_) if lending.stopped() => continue,
                page => page?,
            };
            links.extend(registration.accept(request, &page)?);
            if let Some(state) = &mut state {
                state.checkpoint.visited.insert(
                    page.capture.address.to_string(),
                    page.capture.id.map(Into::into),
                );
            }
            dirty = true;
            if request.pattern.matches(&page.capture.address) {
                captured += 1;
                *accepted = true;
                progress
                    .update(Update::Page(Box::new(page.capture)))
                    .await?;
            }
        }
        Ok(Some(Report {
            captured,
            ending: if registration.capped {
                Ending::Capped
            } else {
                Ending::Finished
            },
        }))
    }

    async fn collect_address(
        &self,
        name: &str,
        frontier: &Frontier,
        address: Address,
        hop: &Hop,
        lending: &Lending,
    ) -> Result<ResultPage> {
        if let Some(page) = address.previous {
            return Ok(page);
        }
        ensure!(site(&address.url).as_deref() == Some(name));
        let keep = address.keep || frontier.needs_capture(&address.url)?;
        let job = Job {
            address: address.url,
            linked: address.linked,
            follows: match hop {
                Hop::Start { .. } => address.follows,
                Hop::Link { follows, .. } => *follows,
            },
            attempt: 1,
            crawl: hop.crawl().to_owned(),
            render_hint: None,
        };
        self.visit(job, keep, lending).await.map(|v| v.0)
    }

    async fn fetch(
        &self,
        job: Job,
        clock: CaptureClock,
        keep: bool,
    ) -> Result<(ResultPage, Outcome)> {
        let store = self.archive_writer()?;
        let (mut page, signed, outcome) = self
            .helper
            .get()
            .context("fetcher not running")?
            .borrow(&store, job, clock)
            .await?;
        if keep {
            let (holder, segments, copies) = self.deliver_capture(&signed).await?;
            page.capture.archive = Archive::Saved {
                holder,
                segments,
                copies,
            };
        } else {
            page.capture.id = None;
        }
        Ok((page, outcome))
    }

    pub(super) async fn visit(
        &self,
        mut job: Job,
        keep: bool,
        lending: &Lending,
    ) -> Result<(ResultPage, Outcome)> {
        let helper = self.helper.get().context("fetcher not running")?;
        let name = site(&job.address).context("no site")?;
        let own = self.endpoint.id();
        let dispatching = || -> Result<()> {
            ensure!(
                !lending.stopped() && self.keep.dispatchers(&name).contains(&own),
                "dispatcher changed for {name}"
            );
            Ok(())
        };
        let clock = self.keep.clock(&name);
        let pace = self.keep.pace(&name, self.policy.site_requests_per_second);
        let mut board = self.keep.board_view();
        let mut last = anyhow::anyhow!("no fetcher available");
        let visit_started = Instant::now();
        let max_busy_wait = helper.fetch_timeout().saturating_mul(2);
        let mut failed_peers: HashSet<EndpointId> = HashSet::new();
        let mut refused_peers: HashSet<EndpointId> = HashSet::new();
        let mut backoff = INITIAL_BACKOFF;
        loop {
            if board.has_changed().unwrap_or(false) {
                refused_peers.clear();
            }
            board.borrow_and_update();
            let slot_freed = self.fetching.notified();
            tokio::pin!(slot_freed);
            slot_freed.as_mut().enable();
            dispatching()?;
            let ranking = self.keep.fetch_ranking(job.address.as_str().as_bytes());
            let mut busy = false;
            for id in ranking {
                if failed_peers.contains(&id) || refused_peers.contains(&id) {
                    continue;
                }
                dispatching()?;
                let fetcher = if id == own {
                    let limit = if self.renders_pages() {
                        super::crawl::fetch_concurrency(&self.capacity()?)
                    } else {
                        0
                    };
                    if limit == 0 {
                        refused_peers.insert(id);
                        continue;
                    }
                    Fetcher::Own(limit)
                } else {
                    let opened = timeout(HANDSHAKE.min(helper.fetch_timeout()), async {
                        let place = self.requests.place(id, Place::Borrow).await;
                        let (conn, tx, rx) = self.frontier_stream(self.address(id).await).await?;
                        anyhow::Ok(Fetcher::Peer(place, conn, tx, rx))
                    })
                    .await;
                    match opened.unwrap_or_else(|e| Err(e.into())) {
                        Ok(fetcher) => fetcher,
                        Err(e) => {
                            last = e;
                            failed_peers.insert(id);
                            continue;
                        }
                    }
                };
                let mut slot = pace.start().await;
                if let Err(e) = dispatching() {
                    slot.unused();
                    return Err(e);
                }
                let _loan = lending.lend();
                let permit = if let Fetcher::Own(limit) = fetcher {
                    let Some(permit) = self.fetching.try_acquire(limit) else {
                        slot.unused();
                        busy = true;
                        continue;
                    };
                    Some(permit)
                } else {
                    None
                };
                if job.render_hint.is_none() {
                    job.render_hint = Some(
                        self.keep
                            .method_cache(&name)
                            .lock()
                            .unwrap()
                            .hint(&job.address),
                    );
                }
                let result = match fetcher {
                    Fetcher::Own(_) => {
                        self.fetch(job.clone(), CaptureClock::Dispatcher(clock.clone()), keep)
                            .await
                    }
                    Fetcher::Peer(_place, _conn, mut tx, mut rx) => {
                        let until = Instant::now() + helper.fetch_timeout();
                        slot.lent(until);
                        let lent = dispatcher_date(&clock);
                        let started = Instant::now();
                        let request = Request::Frontier(Box::new(FrontierRequest::Borrow(
                            Box::new(job.clone()),
                            lent,
                            keep,
                        )));
                        let loan = async {
                            timeout(HANDSHAKE, self.requests.send_request(&mut tx, &request))
                                .await??;
                            let reply = Self::loan_reply(&mut rx, lent, started).await?;
                            if let LoanReply::Done(page, _) = &reply {
                                ensure!(
                                    page.capture.address == job.address
                                        && page.capture.id.is_some() == keep
                                );
                                if keep {
                                    let Archive::Saved {
                                        holder,
                                        segments,
                                        copies,
                                    } = page.capture.archive
                                    else {
                                        anyhow::bail!("missing archive receipt");
                                    };
                                    ensure!(
                                        copies > 0
                                            && self
                                                .confirms_capture(
                                                    &name,
                                                    job.address.as_str(),
                                                    holder,
                                                    segments
                                                )
                                                .await?
                                    );
                                }
                                clock.fetch_max(
                                    lent.saturating_add(started.elapsed().as_nanos() as i64),
                                    Ordering::Relaxed,
                                );
                            }
                            anyhow::Ok(reply)
                        };
                        match timeout_at(until, loan)
                            .await
                            .unwrap_or_else(|e| Err(e.into()))
                        {
                            Ok(LoanReply::Done(page, outcome)) => Ok((*page, outcome)),
                            Ok(LoanReply::Busy) => {
                                slot.unused();
                                busy = true;
                                continue;
                            }
                            Ok(LoanReply::Refused) => {
                                slot.unused();
                                refused_peers.insert(id);
                                continue;
                            }
                            Err(e) => Err(e),
                        }
                    }
                };
                drop(permit);
                match result {
                    Ok((page, outcome)) => {
                        if page.capture.flag.is_none()
                            && let Some(obs) = page.capture.render
                        {
                            self.keep
                                .method_cache(&name)
                                .lock()
                                .unwrap()
                                .record(&job.address, obs);
                        }
                        slot.finish(outcome);
                        return Ok((page, outcome));
                    }
                    Err(e) => {
                        last = e;
                        slot.lost();
                        failed_peers.insert(id);
                        job.attempt += 1;
                        if job.attempt >= MAX_ATTEMPTS {
                            return Err(last);
                        }
                    }
                }
            }
            if !busy || visit_started.elapsed() >= max_busy_wait || job.attempt >= MAX_ATTEMPTS {
                return Err(last);
            }
            let remaining = max_busy_wait.saturating_sub(visit_started.elapsed());
            tokio::select! {
                _ = slot_freed => {
                    backoff = INITIAL_BACKOFF;
                }
                _ = board.changed() => {
                    refused_peers.clear();
                    backoff = INITIAL_BACKOFF;
                }
                _ = tokio::time::sleep(backoff.min(remaining)) => {
                    backoff = (backoff * 2).min(MAX_BACKOFF);
                    if visit_started.elapsed() >= max_busy_wait {
                        return Err(last);
                    }
                }
            }
        }
    }

    pub(super) async fn loan_reply(
        rx: &mut RecvStream,
        lent: i64,
        started: Instant,
    ) -> Result<LoanReply> {
        let mut size = [0; 4];
        rx.read_exact(&mut size).await?;
        let tag = u32::from_le_bytes(size);
        if tag == LOAN_BUSY {
            return Ok(LoanReply::Busy);
        }
        if tag == LOAN_REFUSED {
            return Ok(LoanReply::Refused);
        }
        let size = tag as usize;
        ensure!(size <= MAX_REPORT);
        let mut report = vec![0; size];
        rx.read_exact(&mut report).await?;
        let page = ResultPage::decode(&report)?;
        let outcome = serde_json::from_slice(&rx.read_to_end(256).await?)?;
        let received = lent.saturating_add(started.elapsed().as_nanos().try_into()?);
        ensure!(
            (lent as u64 / 1_000_000..=received as u64 / 1_000_000)
                .contains(&page.capture.observed_at_millis),
            "capture outside loan"
        );
        Ok(LoanReply::Done(Box::new(page), outcome))
    }

    pub(super) async fn borrow(
        &self,
        conn: Connection,
        mut tx: SendStream,
        job: Job,
        lent: i64,
        received: Instant,
        retain: bool,
    ) -> Result<()> {
        let name = site(&job.address).context("no site")?;
        let keep = &self.keep;
        let helper = self.helper.get().context("fetcher not running")?;
        #[cfg(test)]
        self.keep.loans.fetch_add(1, Ordering::Relaxed);
        let permitted = self.renders_pages()
            && helper.ready(&name)
            && keep.dispatchers(&name).contains(&conn.remote_id());
        let limit = if permitted {
            super::crawl::fetch_concurrency(&self.capacity()?)
        } else {
            0
        };
        if !permitted || limit == 0 {
            tx.write_all(&LOAN_REFUSED.to_le_bytes()).await?;
            tx.finish()?;
            timeout(HANDSHAKE, tx.stopped()).await??;
            return Ok(());
        }
        let Some(permit) = self.fetching.try_acquire(limit) else {
            tx.write_all(&LOAN_BUSY.to_le_bytes()).await?;
            tx.finish()?;
            timeout(HANDSHAKE, tx.stopped()).await??;
            return Ok(());
        };
        let fetch = async {
            let clock = CaptureClock::Loan {
                lent: std::time::UNIX_EPOCH + std::time::Duration::from_nanos(lent.try_into()?),
                received,
            };
            let visit = self.fetch(job, clock, retain).await?;
            #[cfg(test)]
            {
                self.reached_gate.notify_one();
                drop(self.reply_gate.lock().await);
            }
            anyhow::Ok(visit)
        };
        let (page, outcome) = tokio::select! {
            visit = fetch => visit?,
            _ = tx.stopped() => return Ok(()),
        };
        let report = page.encode()?;
        let outcome = serde_json::to_vec(&outcome)?;
        tx.write_all(&(report.len() as u32).to_le_bytes()).await?;
        tx.write_all(&report).await?;
        tx.write_all(&outcome).await?;
        drop(permit);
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
