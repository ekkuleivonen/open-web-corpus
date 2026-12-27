use super::{
    Request, RunningPeer,
    dispatch::{Activity, Crawl as DispatchState, Kept, Pending, RankingChanged},
    protocol::{FrontierRequest, HANDSHAKE, MAX_METADATA, NoAnswer, Place},
};
use anyhow::{Context, Result, ensure};
use futures::{StreamExt, stream::FuturesUnordered};
use iroh::{
    EndpointId,
    endpoint::{Connection, ReadError, ReadExactError, RecvStream, SendStream},
};
use iroh_util::connection_pool::ConnectionRef;
use owc_crawl::{
    CrawlRequest, Pattern, Report, Update, Waiting,
    frontier::{Address, Frontier, Handoff, MAX_REDIRECTS, Tally},
    work::{Archive, CaptureReport, Job, MAX_REPORT, ResultPage},
};
use owc_fetcher::{fetch::CaptureClock, rate::Outcome, site};
use owc_store::{SavedCrawl, SignedCapture};
use serde::{Deserialize, Serialize};
use std::{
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
const LOAN_COOLDOWN: u32 = u32::MAX - 3;
const LOAN_DAMAGED: u32 = u32::MAX - 2;
const LOAN_MEMORY: u32 = u32::MAX - 1;
const LOAN_REFUSED: u32 = u32::MAX;
const MAX_COOLDOWN_WAIT: Duration = Duration::from_secs(15 * 60);
const INITIAL_BACKOFF: Duration = Duration::from_millis(25);
const MAX_BACKOFF: Duration = Duration::from_secs(1);
const SHORTEST_SAVE_WAIT: Duration = Duration::from_millis(50);
const LONGEST_SAVE_WAIT: Duration = Duration::from_secs(10);

fn wait_after_saving(took: Duration) -> Duration {
    took.saturating_mul(10)
        .clamp(SHORTEST_SAVE_WAIT, LONGEST_SAVE_WAIT)
}

#[test]
fn slower_saves_wait_longer_but_never_more_than_ten_seconds() {
    let waits = [1, 5, 30, 300, 1_000, 60_000].map(|took| {
        let wait = wait_after_saving(Duration::from_millis(took));
        wait.as_millis()
    });
    assert_eq!(waits, [50, 50, 300, 3_000, 10_000, 10_000]);
}

fn waiting_for_fetcher(count: usize, short: usize, available: u64) -> Waiting {
    if count > 0 && short == count {
        Waiting::Memory {
            needed: super::crawl::FETCH_MEMORY,
            available,
        }
    } else {
        Waiting::Fetcher
    }
}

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
    fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
    }

    fn resume(&self) {
        self.stopped.store(false, Ordering::Relaxed);
    }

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
    Cooldown(Duration),
    Refused,
    Memory(u64),
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) enum Crawl {
    Start(SavedCrawl),
    Link {
        address: Url,
        follows: Option<[u8; 32]>,
        keep: bool,
        crawl: String,
    },
}

impl Crawl {
    fn site(&self) -> Result<String> {
        match self {
            Self::Start(crawl) => Ok(crawl.site()?),
            Self::Link { address, .. } => site(address).context("link has no site"),
        }
    }

    fn limit(&self) -> u64 {
        match self {
            Self::Start(crawl) => crawl.limit,
            Self::Link { .. } => 1,
        }
    }
}

#[derive(Serialize, Deserialize)]
enum Event {
    Update(Update),
    Waiting(Waiting),
    End(Result<Option<Report>, String>),
}

struct Starter<'a> {
    peer: &'a RunningPeer,
    key: String,
    crawl: SavedCrawl,
    updates: mpsc::Sender<Update>,
}

impl Drop for Starter<'_> {
    fn drop(&mut self) {
        self.peer.crawls.disconnected(&self.key);
    }
}

enum Progress<'a> {
    Here(Starter<'a>),
    Observer(Option<mpsc::Sender<Update>>),
    Remote(&'a mut SendStream),
    Link(&'a mut Option<Box<CaptureReport>>),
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
            Self::Here(starter) => {
                let Starter {
                    peer,
                    key,
                    crawl,
                    updates,
                } = starter;
                match &update {
                    Update::Saved { name, copies, .. } => {
                        ensure!(name == key.as_str());
                        if *copies == 1 {
                            peer.start_following(key, crawl).await.with_context(|| {
                                format!("crawl {name} saved but could not add it to the crawl list")
                            })?;
                        }
                    }
                    Update::Waiting(reason) => peer.crawls.waiting(key, *reason),
                    Update::Page(page) => peer.crawls.page(key, page),
                    Update::CatchUp => {
                        peer.crawls.disconnected(key);
                        return Ok(());
                    }
                }
                let _ = updates.try_send(update);
                Ok(())
            }
            Self::Remote(tx) => send(tx, Event::Update(update)).await,
            Self::Observer(slot) => {
                if let Some(tx) = slot {
                    if tx.capacity() <= 1 {
                        let _ = tx.try_send(Update::CatchUp);
                        *slot = None;
                    } else {
                        let _ = tx.try_send(update);
                    }
                }
                Ok(())
            }
            Self::Link(slot) => {
                let Update::Page(capture) = update else {
                    anyhow::bail!("a handed link was answered with a crawl");
                };
                **slot = Some(capture);
                Ok(())
            }
        }
    }
}

pub(super) struct Submission {
    crawl: SavedCrawl,
    updates: mpsc::Sender<Update>,
    done: tokio::sync::oneshot::Sender<Result<Option<Report>>>,
}

fn requested(crawl: &SavedCrawl) -> Result<CrawlRequest> {
    Ok(CrawlRequest {
        pattern: Pattern::parse(&crawl.pattern)?,
        from: Some(crawl.from.parse()?),
        limit: crawl.limit,
    })
}

pub(super) struct Running<'a>(&'a RunningPeer, (String, String));
impl Drop for Running<'_> {
    fn drop(&mut self) {
        let mut activity = self.0.dispatch.activity.lock().unwrap();
        if matches!(activity.get(&self.1), Some(Activity::Collecting)) {
            activity.remove(&self.1);
        }
        self.0.dispatch.active.lock().unwrap().remove(&self.1);
    }
}

impl RunningPeer {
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
        let from = request.starting_address();
        let site = site(&from).context("crawl has no site")?;
        let crawl = SavedCrawl {
            name: format!("{:032x}", rand::random::<u128>()),
            pattern: request.pattern.to_string(),
            from: from.to_string(),
            limit: request.limit,
            began: self.keep.clock(&site).date(self.dispatcher_date()?, &[]),
        };
        let key = format!("{site}/{}", crawl.name);
        self.crawls.reserve_place(&key, &crawl)?;
        let mut here = Progress::Here(Starter {
            peer: self,
            key: key.clone(),
            crawl: crawl.clone(),
            updates: progress.clone(),
        });
        let waiting = match self.route_crawl(&Crawl::Start(crawl), &mut here).await {
            Ok(Some(report)) => {
                self.crawls.finish(&key, &report);
                return Ok(report);
            }
            Ok(None) => {
                self.crawls.disconnected(&key);
                let _ = progress.try_send(Update::Waiting(Waiting::Dispatcher));
                Waiting::Dispatcher
            }
            Err(error) => match error.downcast_ref::<Waiting>() {
                Some(reason @ Waiting::Memory { .. }) => *reason,
                _ => return Err(error),
            },
        };
        tokio::select! {
            biased;
            _ = progress.closed() => anyhow::bail!("stopped watching the crawl"),
            report = self.wait_for_report(&key, &mut here, waiting) => report,
        }
    }

    async fn route_crawl(
        &self,
        crawl: &Crawl,
        progress: &mut Progress<'_>,
    ) -> Result<Option<Report>> {
        let name = crawl.site()?;
        let mut last = anyhow::anyhow!("no dispatcher for {name}");
        for dispatcher in self.keep.dispatch_order(&name, self.endpoint.id()).1 {
            let mut accepted = false;
            let result = if dispatcher == self.endpoint.id() {
                self.dispatch(crawl, progress, &mut accepted).await
            } else {
                self.route_to(dispatcher, crawl, progress, &mut accepted)
                    .await
            };
            match result {
                Err(error) if !accepted => {
                    if !last.is::<Waiting>() {
                        last = error;
                    }
                }
                Err(error)
                    if dispatcher != self.endpoint.id()
                        && matches!(crawl, Crawl::Start(_))
                        && (error.is::<ReadExactError>()
                            || error.is::<tokio::time::error::Elapsed>()) =>
                {
                    return Ok(None);
                }
                result => return result,
            }
        }
        Err(last)
    }

    async fn route_to(
        &self,
        dispatcher: EndpointId,
        crawl: &Crawl,
        progress: &mut Progress<'_>,
        accepted: &mut bool,
    ) -> Result<Option<Report>> {
        let is_start = matches!(crawl, Crawl::Start(_));
        let place = if is_start { Place::Crawl } else { Place::Link };
        let limit = crawl.limit();
        let _place = self.requests.place(dispatcher, place).await;
        let (_conn, mut rx) = self
            .frontier_request(
                self.address(dispatcher).await,
                FrontierRequest::Crawl(crawl.clone()),
            )
            .await
            .map_err(|error| {
                let message = format!(
                    "the dispatcher for {} did not answer ({error})",
                    crawl.site().unwrap_or_default()
                );
                error.context(message)
            })?;
        let most = limit * (u64::from(MAX_REDIRECTS) + 1);
        let mut count = 0;
        let mut finished = 0;
        loop {
            let mut size = [0; 4];
            rx.read_exact(&mut size)
                .await
                .context("dispatcher connection closed")?;
            let size = u32::from_le_bytes(size) as usize;
            ensure!(size <= MAX_METADATA);
            let mut bytes = vec![0; size];
            timeout(HANDSHAKE, rx.read_exact(&mut bytes)).await??;
            match serde_json::from_slice(&bytes)? {
                Event::Update(mut update) => {
                    *accepted = true;
                    match &mut update {
                        Update::CatchUp | Update::Waiting(_) => ensure!(is_start),
                        Update::Page(page) => {
                            count += 1;
                            finished += u64::from(page.redirect.is_none());
                            ensure!(finished <= limit && count <= most);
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
                Event::Waiting(reason) => return Err(reason.into()),
                Event::End(result) => {
                    let Some(report) = result.map_err(anyhow::Error::msg)? else {
                        ensure!(is_start && *accepted);
                        return Ok(None);
                    };
                    ensure!(
                        count <= report.captured
                            && report.captured <= most
                            && report.captured.saturating_sub(report.redirects) <= limit
                    );
                    return Ok(Some(report));
                }
            }
        }
    }

    pub(super) async fn serve_crawl(&self, mut tx: SendStream, crawl: Crawl) -> Result<()> {
        tx.write_all(&[1]).await?;
        let result = async {
            self.dispatch(&crawl, &mut Progress::Remote(&mut tx), &mut false)
                .await
        }
        .await;
        let event = match result {
            Err(error) => match error.downcast::<Waiting>() {
                Ok(reason) => Event::Waiting(reason),
                Err(error) => Event::End(Err(error.to_string())),
            },
            Ok(report) => Event::End(Ok(report)),
        };
        send(&mut tx, event).await?;
        tx.finish()?;
        timeout(HANDSHAKE, tx.stopped()).await??;
        Ok(())
    }

    async fn dispatch(
        &self,
        crawl: &Crawl,
        progress: &mut Progress<'_>,
        accepted: &mut bool,
    ) -> Result<Option<Report>> {
        ensure!(self.helper.get().is_some(), "dispatcher unavailable");
        let saved = match crawl {
            Crawl::Start(saved) => saved,
            Crawl::Link {
                address,
                follows,
                keep,
                crawl: name,
            } => {
                let site = crawl.site()?;
                self.dispatch_job(&site, 1).await?;
                let capture = self
                    .collect_link(&site, address, *follows, *keep, name)
                    .await?;
                *accepted = true;
                let redirects = u64::from(capture.redirect.is_some());
                let flagged = u64::from(redirects == 0 && capture.flag.is_some());
                progress.update(Update::Page(Box::new(capture))).await?;
                return Ok(Some(
                    Tally {
                        captured: 1,
                        redirects,
                        flagged,
                        ..Default::default()
                    }
                    .into(),
                ));
            }
        };
        let (updates, mut rx) = mpsc::channel(32);
        let (done, result) = tokio::sync::oneshot::channel();
        self.keep
            .submit
            .send(Submission {
                crawl: saved.clone(),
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
            crawl: saved,
            updates,
            done,
        } = submission;
        let crawl = saved.name.clone();
        let result = self.save_and_collect(saved, updates).await;
        match &result {
            Ok(None) => tracing::info!(%crawl, "crawl handed over"),
            Ok(Some(report)) => tracing::info!(
                %crawl,
                captured = report.captured,
                redirects = report.redirects,
                flagged = report.flagged,
                ending = ?report.ending,
                "crawl ended"
            ),
            Err(error) => tracing::warn!(%crawl, error = format!("{error:#}"), "crawl stopped"),
        }
        let _ = done.send(result);
    }

    async fn save_and_collect(
        &self,
        saved: SavedCrawl,
        updates: mpsc::Sender<Update>,
    ) -> Result<Option<Report>> {
        let request = requested(&saved)?;
        let site = saved.site()?;
        let name = saved.name.clone();
        ensure!(
            name.len() == 32
                && name.bytes().all(|b| b.is_ascii_hexdigit())
                && (1..=owc_crawl::CEILING).contains(&request.limit)
        );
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
        let mut progress = Progress::Observer(Some(updates));
        self.collect_crawl(&request, &mut progress, state).await
    }

    async fn wait_for_report(
        &self,
        key: &str,
        progress: &mut Progress<'_>,
        waiting: Waiting,
    ) -> Result<Report> {
        let mut previous = Some(waiting);
        let (site, name) = key.split_once('/').unwrap();
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            let Progress::Here(starter) = progress else {
                unreachable!()
            };
            let state = self
                .first_dispatch(site, name, |state| state.crawl == starter.crawl)
                .await;
            #[cfg(test)]
            if state.is_err() {
                self.reached_gate.notify_one();
            }
            if state.is_err() && self.keep.dispatchers(site).is_empty() {
                if let Some(problem) = self.browser_check().clock_problem {
                    anyhow::bail!("Crawl paused. {problem}");
                }
                anyhow::bail!(
                    "Crawl paused: no dispatcher is available. Its saved progress resumes when one returns."
                );
            }
            let reason = match state {
                Ok(None) => {
                    self.record_progress(key, Ok(None));
                    anyhow::bail!(owc_control::CrawlState::Gone.to_string());
                }
                Err(_) => Waiting::Dispatcher,
                Ok(Some((state, activity))) => {
                    if let Some(note) = &state.end {
                        let report = Report {
                            ended: Some(note.ended),
                            ..Tally {
                                capped: note.capped,
                                ..state.checkpoint.tally()
                            }
                            .into()
                        };
                        self.record_progress(key, Ok(Some((state, activity))));
                        return Ok(report);
                    }
                    match activity {
                        Activity::Waiting(reason) => reason,
                        Activity::Idle => Waiting::Dispatcher,
                        Activity::Collecting => {
                            previous = None;
                            continue;
                        }
                    }
                }
            };
            if previous != Some(reason) {
                progress.update(Update::Waiting(reason)).await?;
                previous = Some(reason);
            }
            if reason == Waiting::Fetcher {
                return Err(reason.into());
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
        let request = requested(&state.crawl)?;
        self.collect_crawl(&request, &mut Progress::Observer(None), state)
            .await?;
        Ok(())
    }

    async fn collect_link(
        &self,
        name: &str,
        linked: &Url,
        follows: Option<[u8; 32]>,
        keep: bool,
        crawl: &str,
    ) -> Result<CaptureReport> {
        let frontier = self.keep.frontier(name)?;
        let registration = frontier.register_link(linked.clone(), follows, keep)?;
        let mut changes = registration.changes();
        let address = loop {
            changes.borrow_and_update();
            if let Some(address) = registration.next_address()? {
                break address;
            }
            changes.changed().await?;
        };
        let page = self
            .collect_address(name, &frontier, address, crawl, &Lending::default())
            .await?;
        registration.share(&page)?;
        Ok(page.capture)
    }

    async fn collect_crawl(
        &self,
        request: &CrawlRequest,
        progress: &mut Progress<'_>,
        state: DispatchState,
    ) -> Result<Option<Report>> {
        let key = (state.crawl.site()?, state.crawl.name.clone());
        self.dispatch
            .activity
            .lock()
            .unwrap()
            .insert(key, Activity::Collecting);
        let mut browser = self.browser.subscribe();
        let mut paused = None;
        let result = tokio::select! {
            biased;
            check = browser.wait_for(|check| !check.complete()) => Err(anyhow::anyhow!(check?.refusal())),
            result = self.collect(request, progress, state, &mut paused) => result,
        };
        if (result.is_err() || paused.is_some()) && !self.renders_pages() {
            return Ok(None);
        }
        match (result, paused) {
            (Err(problem), Some(reason)) => {
                let error = anyhow::anyhow!(
                    "could not save the crawl’s progress: {problem:#}. It was already pausing: {reason:#}"
                );
                tracing::warn!(%error, "a pausing crawl lost its latest progress");
                Err(error)
            }
            (Ok(None), Some(reason)) => Err(reason),
            (result, _) => result,
        }
    }

    async fn show_waiting(
        &self,
        key: &(String, String),
        error: &anyhow::Error,
        progress: &mut Progress<'_>,
    ) -> Result<()> {
        if let Some(&reason) = error.downcast_ref::<Waiting>() {
            let waiting = Activity::Waiting(reason);
            self.dispatch
                .activity
                .lock()
                .unwrap()
                .insert(key.clone(), waiting);
            progress.update(Update::Waiting(reason)).await?;
        }
        Ok(())
    }

    async fn collect(
        &self,
        request: &CrawlRequest,
        progress: &mut Progress<'_>,
        mut state: DispatchState,
        paused: &mut Option<anyhow::Error>,
    ) -> Result<Option<Report>> {
        let name = state.crawl.site()?;
        let crawl = state.crawl.name.clone();
        let key = (name.clone(), crawl.clone());
        let frontier = self.keep.frontier(&name)?;
        let mut registration = frontier.register(request)?;
        let mut links = std::collections::VecDeque::new();
        let clock = self.keep.clock(&name);
        let pace = self.keep.pace(&name, self.policy.site_requests_per_second);
        let c = &state.checkpoint;
        clock.date(self.dispatcher_date()?, &[state.crawl.began, c.clock]);
        if c.clock != 0 {
            pace.restore(c.clock, c.next_at, c.interval_micros, &c.releases);
            links = registration
                .restore(
                    request,
                    c.visited.keys(),
                    c.tally(),
                    c.pending.iter().map(|p| Handoff {
                        jump: p.jump,
                        linked: p.linked.clone(),
                        keep: p.keep,
                        follows: p.follows.map(|h| *h.as_bytes()),
                        redirects: p.redirects,
                        start: p.start,
                    }),
                )?
                .into();
        }
        let mut changes = registration.changes();
        let mut board = self.keep.board_view();
        let lending = Lending::default();
        let starting = matches!(progress, Progress::Observer(Some(_)));
        let mut check_earlier =
            starting && self.keep.dispatchers(&name).contains(&self.endpoint.id());
        let bytes = state.footprint()?.0;
        let run_earlier = check_earlier;
        let earlier = async {
            if run_earlier {
                let peers = self.keep.earlier_dispatchers(&name, self.endpoint.id());
                if self
                    .earlier_dispatcher_available(&name, bytes, peers)
                    .await
                    .is_some()
                {
                    return;
                }
            }
            std::future::pending().await
        };
        tokio::pin!(earlier);
        let mut pending = FuturesUnordered::new();
        let mut dirty = false;
        let mut full = false;
        let mut flush = Instant::now() + SHORTEST_SAVE_WAIT;
        'collecting: loop {
            changes.borrow_and_update();
            if paused.is_some() && lending.all_returned() && !dirty {
                return Ok(None);
            }
            while !lending.stopped() && links.is_empty() && pending.len() < pace.in_flight_limit() {
                let Some(address) = registration.next_address()? else {
                    break;
                };
                pending.push(self.collect_address(&name, &frontier, address, &crawl, &lending));
            }
            let done = if lending.stopped() && full {
                lending.all_returned()
            } else {
                pending.is_empty()
                    && links.is_empty()
                    && !registration.waiting()?
                    && (!lending.stopped() || registration.pending()?.is_empty())
            };
            if (lending.all_returned() || !lending.stopped())
                && (done
                    || lending.stopped()
                    || Instant::now() >= flush
                    || (dirty && pending.is_empty() && !links.is_empty()))
            {
                let save = dirty || done;
                let started = Instant::now();
                let checkpoint = |dispatch: &mut DispatchState| -> Result<()> {
                    let c = &mut dispatch.checkpoint;
                    c.count(&registration.tally);
                    c.clock = clock.date(self.dispatcher_date()?, &[]);
                    (c.next_at, c.interval_micros, c.releases) = pace.snapshot();
                    c.recent.clear();
                    c.pending = links
                        .iter()
                        .chain(registration.pending()?.iter())
                        .map(|link| Pending {
                            linked: link.linked.clone(),
                            jump: link.jump,
                            keep: link.keep,
                            follows: link.follows.map(Into::into),
                            redirects: link.redirects,
                            start: link.start,
                        })
                        .collect();
                    if done {
                        c.pending.clear();
                        dispatch.end = Some(owc_store::EndNote {
                            site: name.clone(),
                            name: dispatch.crawl.name.clone(),
                            began: dispatch.crawl.began,
                            ended: c.clock.max(dispatch.crawl.began),
                            capped: c.capped,
                        });
                    }
                    Ok(())
                };
                if save {
                    checkpoint(&mut state)?;
                    if !full
                        && !done
                        && state.checkpoint.size() > self.policy.checkpoint_bytes.get()
                    {
                        full = true;
                        let waiting = registration.stop()? + links.len();
                        links.clear();
                        tracing::warn!(site = %name, %crawl, waiting, "crawl stops here: its saved progress is full");
                        continue;
                    }
                }
                loop {
                    let (ranks, order) = self.keep.dispatch_order(&name, self.endpoint.id());
                    let leads = !lending.stopped()
                        && (order.first() == Some(&self.endpoint.id())
                            || self.dispatch_job(&name, state.footprint()?.0).await.is_ok());
                    if !leads && (!lending.all_returned() || (full && !done)) {
                        lending.stop();
                        if lending.all_returned() {
                            continue 'collecting;
                        }
                        break;
                    }
                    if !leads {
                        if !save {
                            checkpoint(&mut state)?;
                        }
                        match self.hand_back_dispatch(&state, &ranks).await {
                            Err(error) if error.is::<RankingChanged>() => continue,
                            Ok((saved, confirmed)) => {
                                state = saved;
                                dirty = false;
                                if confirmed
                                    || full
                                    || paused.is_some()
                                    || !self
                                        .keep
                                        .all_dispatchers(&name)
                                        .contains(&self.endpoint.id())
                                {
                                    return Ok(None);
                                }
                                pending.clear();
                                registration.release_in_flight()?;
                                lending.resume();
                                break;
                            }
                            Err(error) => return Err(error),
                        }
                    } else if save {
                        match self.commit_dispatch(&state, &ranks).await {
                            Err(error) if error.is::<RankingChanged>() => continue,
                            saved => state = saved?,
                        }
                        dirty = false;
                        break;
                    } else {
                        break;
                    }
                }
                flush = Instant::now() + wait_after_saving(started.elapsed());
            }
            if done {
                break;
            }
            let (capture, accepted) = if pending.is_empty()
                && let Some(link) = links.front()
            {
                let handed = Crawl::Link {
                    address: link.linked.clone(),
                    follows: link.follows,
                    keep: link.keep,
                    crawl: crawl.clone(),
                };
                let mut capture = None;
                let routed =
                    Box::pin(self.route_crawl(&handed, &mut Progress::Link(&mut capture))).await;
                if let Err(error) = routed {
                    let error = error.context(format!(
                        "partial crawl: {} captured; could not confirm the handoff to {}",
                        registration.tally.captured,
                        handed.site().unwrap_or_default()
                    ));
                    self.show_waiting(&key, &error, progress).await?;
                    *paused = Some(error);
                    return Ok(None);
                }
                let capture = capture.context("a handed link came back without its capture")?;
                ensure!(
                    (capture.id.is_some() || !link.keep)
                        && capture.address == owc_parse::normal_form(&link.linked)
                );
                links.pop_front();
                let accepted = registration.accept_handed(request, &capture)?;
                (capture, accepted)
            } else {
                let page = tokio::select! {
                    biased;
                    _ = &mut earlier, if check_earlier && !lending.stopped() => {
                        check_earlier = false;
                        lending.stop();
                        continue;
                    }
                    _ = tokio::time::sleep_until(flush), if !lending.stopped() => continue,
                    _ = board.changed(), if !lending.stopped() => {
                        flush = Instant::now();
                        continue;
                    }
                    _ = changes.changed(), if pending.is_empty() => continue,
                    Some(page) = pending.next() => page,
                };
                let page = match page {
                    Err(_) if lending.stopped() => continue,
                    Err(error) => {
                        self.show_waiting(&key, &error, progress).await?;
                        lending.stop();
                        *paused = Some(error);
                        continue;
                    }
                    Ok(page) => page,
                };
                let accepted = registration.accept(request, &page)?;
                (Box::new(page.capture), accepted)
            };
            links.extend(accepted.links);
            state.checkpoint.visited.insert(
                capture.address.to_string(),
                capture
                    .id
                    .filter(|_| accepted.kept)
                    .map(|id| Kept::new(id.into(), capture.segment())),
            );
            dirty = true;
            if accepted.kept {
                progress.update(Update::Page(capture)).await?;
            }
        }
        let mut report = Report::from(registration.tally.clone());
        report.ended = state.end.map(|note| note.ended);
        Ok(Some(report))
    }

    async fn collect_address(
        &self,
        name: &str,
        frontier: &Frontier,
        address: Address,
        crawl: &str,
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
            follows: address.follows,
            crawl: crawl.to_owned(),
            segment: 0,
            render_hint: None,
        };
        let before = self.delivery_count(name).await?;
        let mut visited = self.visit(job.clone(), keep, lending).await;
        if let Err(error) = &visited
            && error.downcast_ref::<Waiting>() == Some(&Waiting::DamagedFile)
        {
            self.keep.delivery_counts.lock().unwrap().remove(name);
            if self.delivery_count(name).await? > before {
                visited = self.visit(job, keep, lending).await;
            }
        }
        visited.map(|v| v.0)
    }

    pub(super) async fn fetch(
        &self,
        job: Job,
        clock: CaptureClock,
        keep: bool,
    ) -> Result<(ResultPage, Outcome)> {
        let store = self.archive_writer()?;
        let helper = self.helper.get().context("fetcher not running")?;
        let mut browser = self.browser.subscribe();
        let (mut page, signed, outcome) = tokio::select! {
            biased;
            check = browser.wait_for(|check| !check.complete()) => anyhow::bail!(check?.refusal()),
            result = helper.borrow(&store, job, clock) => result?,
        };
        ensure!(self.renders_pages(), self.browser_check().refusal());
        if keep {
            let (holder, copies) = self.deliver_capture(&signed).await?;
            page.capture.archive = Archive::Saved {
                holder,
                segment: signed.record().segment.unwrap_or(0),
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
        job.segment = self.delivery_count(&name).await? - 1;
        let own = self.endpoint.id();
        let dispatching = || -> Result<()> {
            ensure!(
                self.renders_pages()
                    && !lending.stopped()
                    && self.keep.all_dispatchers(&name).contains(&own),
                "dispatcher changed for {name}"
            );
            Ok(())
        };
        let clock = self.keep.clock(&name);
        let pace = self.keep.pace(&name, self.policy.site_requests_per_second);
        let mut board = self.keep.board_view();
        let mut last = anyhow::anyhow!("no fetcher available");
        let mut busy_waited = Duration::ZERO;
        let max_busy_wait = helper.fetch_timeout().saturating_mul(2);
        let mut backoff = INITIAL_BACKOFF;
        let mut cached_hint: Option<(owc_fetcher::RenderHint, u64)> = None;
        let mut approval: Option<bool> = None;
        loop {
            board.borrow_and_update();
            let slot_freed = self.fetching.notified();
            tokio::pin!(slot_freed);
            slot_freed.as_mut().enable();
            dispatching()?;
            let (ask, unanswered) = self.keep.fetchers(job.address.as_str().as_bytes());
            let mut busy = false;
            let mut min_cooldown_until: Option<Instant> = None;
            let mut short = 0;
            let mut available = 0;
            let to_try_now = ask.len();
            let count = to_try_now + unanswered.len();
            for (place, id) in ask.into_iter().chain(unanswered).enumerate() {
                if place == to_try_now && (busy || min_cooldown_until.is_some()) {
                    break;
                }
                dispatching()?;
                let own_limit = if id == own {
                    let limit = if self.renders_pages() {
                        let capacity = self.capacity()?;
                        if let Some(bytes) = super::crawl::shortfall(&capacity) {
                            short += 1;
                            available = available.max(bytes);
                        }
                        super::crawl::fetch_concurrency(&capacity)
                    } else {
                        0
                    };
                    if limit == 0 {
                        continue;
                    }
                    if let Some(wait) = helper.site_cooldown(&name) {
                        let until = Instant::now() + wait;
                        min_cooldown_until =
                            Some(min_cooldown_until.map_or(until, |prev| prev.min(until)));
                        continue;
                    }
                    Some(limit)
                } else {
                    None
                };
                let mut logged_wait = false;
                let Some((mut slot, fetcher)) = (loop {
                    if !logged_wait
                        && let Some(wait) = pace.next_wait()
                        && wait >= Duration::from_secs(1)
                    {
                        tracing::info!(
                            site = %name,
                            wait_ms = wait.as_millis() as u64,
                            "waiting for site pace"
                        );
                        logged_wait = true;
                    }
                    pace.wait_ready().await;
                    dispatching()?;
                    if let Some(limit) = own_limit {
                        let expected_browser = self
                            .keep
                            .method_cache(&name)
                            .lock()
                            .unwrap()
                            .expects_browser(&job.address);
                        if let Some(slot) = pace.try_start(expected_browser) {
                            break Some((slot, Fetcher::Own(limit)));
                        }
                        continue;
                    }
                    let place = self.requests.place(id, Place::Borrow).await;
                    let (conn, tx, rx) = match self.frontier_stream(self.address(id).await).await {
                        Ok(stream) => stream,
                        Err(e) => {
                            last = e;
                            break None;
                        }
                    };
                    dispatching()?;
                    let expected_browser = self
                        .keep
                        .method_cache(&name)
                        .lock()
                        .unwrap()
                        .expects_browser(&job.address);
                    if let Some(slot) = pace.try_start(expected_browser) {
                        break Some((slot, Fetcher::Peer(place, conn, tx, rx)));
                    }
                    drop((place, conn, tx, rx));
                }) else {
                    continue;
                };
                let _loan = lending.lend();
                let permit = if let Fetcher::Own(limit) = fetcher {
                    let Some(permit) = self.fetching.try_acquire(limit) else {
                        slot.unused();
                        busy = true;
                        continue;
                    };
                    if let Err(wait) = helper.try_take_site(&name) {
                        drop(permit);
                        slot.unused();
                        let until = Instant::now() + wait;
                        min_cooldown_until =
                            Some(min_cooldown_until.map_or(until, |prev| prev.min(until)));
                        continue;
                    }
                    Some(permit)
                } else {
                    None
                };
                let mut send_job = job.clone();
                if send_job.render_hint.is_none() {
                    let method_cache = self.keep.method_cache(&name);
                    let mut cache = method_cache.lock().unwrap();
                    let revision = cache.generation();
                    let hint = match cached_hint {
                        Some((prev, prev_rev)) if prev_rev == revision => prev,
                        _ => {
                            let next = if let Some(canary) = approval {
                                cache.refresh_hint(
                                    &send_job.address,
                                    owc_fetcher::RenderHint::SkipIfUsual {
                                        typical_bytes: 0,
                                        canary,
                                    },
                                )
                            } else {
                                let drawn = cache.hint(&send_job.address);
                                if let owc_fetcher::RenderHint::SkipIfUsual { canary, .. } = drawn {
                                    approval = Some(canary);
                                }
                                drawn
                            };
                            cached_hint = Some((next, revision));
                            next
                        }
                    };
                    drop(cache);
                    send_job.render_hint = Some(hint);
                }
                let sending_browser = !matches!(
                    send_job.render_hint,
                    Some(owc_fetcher::RenderHint::SkipIfUsual { canary: false, .. })
                );
                slot.set_browser(sending_browser);
                let result = match fetcher {
                    Fetcher::Own(_) => {
                        self.fetch(send_job, CaptureClock::Dispatcher(clock.clone()), keep)
                            .await
                    }
                    Fetcher::Peer(_place, conn, mut tx, mut rx) => {
                        let until = Instant::now() + helper.fetch_timeout();
                        slot.lent(until);
                        let lent = clock.date(self.dispatcher_date()?, &[]);
                        let started = Instant::now();
                        let request = Request::Frontier(Box::new(FrontierRequest::Borrow(
                            Box::new(send_job),
                            lent,
                            keep,
                        )));
                        let loan = async {
                            timeout(HANDSHAKE, self.requests.send_request(&mut tx, &request))
                                .await??;
                            let mut reply =
                                std::pin::pin!(Self::loan_reply(&mut rx, lent, started));
                            let answer =
                                self.wait_for_answer(&conn, &tx, HANDSHAKE, reply.as_mut());
                            let reply = match answer.await {
                                Ok(reply) => reply?,
                                Err(error) if error.is::<NoAnswer>() => return Err(error),
                                Err(_) => reply.await?,
                            };
                            if let LoanReply::Done(page, _) = &reply {
                                ensure!(
                                    page.capture.address == job.address
                                        && page.capture.id.is_some() == keep
                                );
                                if keep {
                                    ensure!(
                                        matches!(page.capture.archive, Archive::Saved { copies, .. } if copies > 0),
                                        "missing archive receipt"
                                    );
                                }
                                let received =
                                    lent.saturating_add(started.elapsed().as_nanos().try_into()?);
                                clock.date(self.dispatcher_date()?, &[received]);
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
                            Ok(LoanReply::Cooldown(wait)) => {
                                slot.unused();
                                let until = Instant::now() + wait;
                                min_cooldown_until =
                                    Some(min_cooldown_until.map_or(until, |prev| prev.min(until)));
                                continue;
                            }
                            Ok(reason @ (LoanReply::Refused | LoanReply::Memory(_))) => {
                                if let LoanReply::Memory(bytes) = reason {
                                    short += 1;
                                    available = available.max(bytes);
                                }
                                slot.unused();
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
                        slot.finish(*id.as_bytes(), outcome);
                        return Ok((page, outcome));
                    }
                    Err(e) => {
                        tracing::debug!(
                            site = %name,
                            address = %job.address,
                            fetcher = %id,
                            error = format!("{e:#}"),
                            "a loan failed"
                        );
                        slot.lost();
                        if e.is::<Waiting>() {
                            return Err(e);
                        }
                        last = e;
                    }
                }
            }
            if busy && busy_waited < max_busy_wait {
                let remaining = max_busy_wait.saturating_sub(busy_waited);
                let mut wait = backoff.min(remaining);
                if let Some(until) = min_cooldown_until {
                    wait = wait.min(until.saturating_duration_since(Instant::now()));
                }
                let slept = Instant::now();
                tokio::select! {
                    _ = slot_freed => {
                        backoff = INITIAL_BACKOFF;
                    }
                    _ = board.changed() => {
                        backoff = INITIAL_BACKOFF;
                    }
                    _ = tokio::time::sleep(wait) => {
                        backoff = (backoff * 2).min(MAX_BACKOFF);
                    }
                }
                busy_waited += slept.elapsed();
            } else if let Some(until) = min_cooldown_until {
                let wait = until
                    .saturating_duration_since(Instant::now())
                    .min(MAX_COOLDOWN_WAIT);
                if wait >= Duration::from_secs(1) {
                    tracing::info!(
                        site = %name,
                        wait_ms = wait.as_millis() as u64,
                        "waiting for fetcher cooldown"
                    );
                }
                tokio::select! {
                    _ = board.changed() => {}
                    _ = tokio::time::sleep(wait) => {}
                }
                busy_waited = Duration::ZERO;
                backoff = INITIAL_BACKOFF;
            } else {
                return Err(last.context(waiting_for_fetcher(count, short, available)));
            }
        }
    }

    pub(super) async fn loan_reply(
        rx: &mut RecvStream,
        lent: i64,
        started: Instant,
    ) -> Result<LoanReply> {
        let mut size = [0; 4];
        match rx.read_exact(&mut size).await {
            Err(ReadExactError::ReadError(ReadError::Reset(code))) if code == 1u8.into() => {
                return Ok(LoanReply::Refused);
            }
            read => read?,
        }
        let tag = u32::from_le_bytes(size);
        if tag == LOAN_BUSY {
            return Ok(LoanReply::Busy);
        }
        if tag == LOAN_COOLDOWN {
            let mut millis = [0; 8];
            rx.read_exact(&mut millis).await?;
            let wait = Duration::from_millis(u64::from_le_bytes(millis)).min(MAX_COOLDOWN_WAIT);
            return Ok(LoanReply::Cooldown(wait));
        }
        if tag == LOAN_DAMAGED {
            return Err(Waiting::DamagedFile.into());
        }
        if tag == LOAN_MEMORY {
            let mut bytes = [0; 8];
            rx.read_exact(&mut bytes).await?;
            let available = u64::from_le_bytes(bytes);
            ensure!(available < super::crawl::FETCH_MEMORY);
            return Ok(LoanReply::Memory(available));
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
        let permitted =
            self.renders_pages() && keep.all_dispatchers(&name).contains(&conn.remote_id());
        let capacity = permitted.then(|| self.capacity()).transpose()?;
        let limit = capacity.as_ref().map_or(0, super::crawl::fetch_concurrency);
        if limit == 0 {
            if let Some(available) = capacity.as_ref().and_then(super::crawl::shortfall) {
                tx.write_all(&LOAN_MEMORY.to_le_bytes()).await?;
                tx.write_all(&available.to_le_bytes()).await?;
            } else {
                tx.write_all(&LOAN_REFUSED.to_le_bytes()).await?;
            }
            tx.finish()?;
            timeout(HANDSHAKE, tx.stopped()).await??;
            return Ok(());
        }
        if let Some(wait) = helper.site_cooldown(&name) {
            let millis = (wait.as_millis() as u64).max(1);
            tx.write_all(&LOAN_COOLDOWN.to_le_bytes()).await?;
            tx.write_all(&millis.to_le_bytes()).await?;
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
        if let Err(wait) = helper.try_take_site(&name) {
            drop(permit);
            let millis = (wait.as_millis() as u64).max(1);
            tx.write_all(&LOAN_COOLDOWN.to_le_bytes()).await?;
            tx.write_all(&millis.to_le_bytes()).await?;
            tx.finish()?;
            timeout(HANDSHAKE, tx.stopped()).await??;
            return Ok(());
        }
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
        let visit = tokio::select! {
            visit = fetch => visit,
            _ = tx.stopped() => return Ok(()),
        };
        if let Err(error) = &visit
            && error.downcast_ref::<Waiting>() == Some(&Waiting::DamagedFile)
        {
            tx.write_all(&LOAN_DAMAGED.to_le_bytes()).await?;
            tx.finish()?;
            timeout(HANDSHAKE, tx.stopped()).await??;
            return Ok(());
        }
        let (page, outcome) = visit?;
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

#[cfg(test)]
pub(super) async fn collect_with_full_observer(
    dispatcher: &RunningPeer,
    starter: &std::sync::Arc<RunningPeer>,
    crawl: SavedCrawl,
) -> Result<()> {
    let key = format!("{}/{}", crawl.site()?, crawl.name);
    let (tx, mut rx) = mpsc::channel(3);
    let report = dispatcher
        .save_and_collect(crawl.clone(), tx)
        .await?
        .unwrap();
    assert_eq!(report.captured, 2);
    let mut here = Progress::Here(Starter {
        peer: starter,
        key: key.clone(),
        crawl,
        updates: mpsc::channel(1).0,
    });
    here.update(rx.try_recv()?).await?;
    let update = rx.try_recv()?;
    assert!(matches!(update, Update::CatchUp));
    here.update(update).await?;
    assert!(rx.recv().await.is_none());
    let status = starter.crawl_status(&key).await?;
    assert_eq!(status.captures, 2);
    assert!(status.ended.is_some() && !status.last_known);
    Ok(())
}
