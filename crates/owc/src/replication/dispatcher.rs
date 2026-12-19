use super::{
    Replication, Request,
    protocol::{self, FrontierRequest, HANDSHAKE, MAX_METADATA, Place},
};
use anyhow::{Context, Result, ensure};
use futures::{StreamExt, stream::FuturesUnordered};
use iroh::{
    EndpointId,
    endpoint::{Connection, SendStream},
};
use owc_crawl::{
    CrawlRequest, Ending, Pattern, Report,
    frontier::{Address, Frontier},
    work::{Archive, CaptureReport, Job, MAX_REPORT, ResultPage},
};
use owc_fetcher::{rate::Outcome, site};
use owc_store::SignedCapture;
use serde::{Deserialize, Serialize};
use tokio::{
    sync::mpsc,
    time::{Instant, timeout, timeout_at},
};
use url::Url;

pub(super) type Visit = (ResultPage, SignedCapture, Outcome);

#[derive(Serialize, Deserialize)]
pub(super) struct Want {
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
    Page(Box<CaptureReport>),
    End(Result<Report, String>),
}

enum Progress<'a> {
    Here(mpsc::Sender<CaptureReport>),
    Remote(&'a mut SendStream),
}

async fn send(tx: &mut SendStream, event: Event) -> Result<()> {
    let bytes = serde_json::to_vec(&event)?;
    ensure!(bytes.len() <= MAX_METADATA);
    timeout(HANDSHAKE, async {
        tx.write_all(&(bytes.len() as u32).to_le_bytes()).await?;
        tx.write_all(&bytes).await
    })
    .await??;
    Ok(())
}

impl Progress<'_> {
    async fn page(&mut self, report: CaptureReport) -> Result<()> {
        match self {
            Self::Here(tx) => tx
                .send(report)
                .await
                .map_err(|_| anyhow::anyhow!("want cancelled")),
            Self::Remote(tx) => send(tx, Event::Page(Box::new(report))).await,
        }
    }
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
    pub(super) async fn register(
        &self,
        request: &CrawlRequest,
        progress: mpsc::Sender<CaptureReport>,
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
        let dispatcher = self.keep.dispatcher(&name)?;
        if dispatcher == self.endpoint.id() {
            return self.collect_want(request, hop, progress).await;
        }
        let session = FrontierRequest::Want(Want {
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
                Event::Page(report) => {
                    count += 1;
                    ensure!(count <= request.limit);
                    progress.page(*report).await?;
                }
                Event::End(result) => {
                    let report = result.map_err(anyhow::Error::msg)?;
                    ensure!(count == report.captured);
                    return Ok(report);
                }
            }
        }
    }

    pub(super) async fn serve_want(&self, mut tx: SendStream, want: Want) -> Result<()> {
        tx.write_all(&[1]).await?;
        let result = async {
            let request = CrawlRequest {
                pattern: Pattern::parse(&want.pattern)?,
                from: want.from,
                limit: want.limit,
            };
            self.collect_want(&request, want.hop, &mut Progress::Remote(&mut tx))
                .await
        }
        .await;
        send(&mut tx, Event::End(result.map_err(|e| e.to_string()))).await?;
        tx.finish()?;
        timeout(HANDSHAKE, tx.stopped()).await??;
        Ok(())
    }

    async fn collect_want(
        &self,
        request: &CrawlRequest,
        hop: Hop,
        progress: &mut Progress<'_>,
    ) -> Result<Report> {
        ensure!(
            matches!(hop, Hop::Start) || request.limit == 1,
            "a handed link needs one credit"
        );
        let keep = &self.keep;
        let name = start(request)?;
        let own = self.endpoint.id();
        ensure!(
            keep.dispatcher(&name)? == own,
            "not the dispatcher of {name}"
        );
        let frontier = keep.frontier(&name)?;
        let mut want = frontier.register(request, matches!(hop, Hop::Start))?;
        let mut captured = 0;
        let mut changes = want.changes();
        let mut pending = FuturesUnordered::new();
        let mut links = Vec::new();
        loop {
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
                progress.page(page.capture).await?;
            }
            if !pending.is_empty() {
                continue;
            }
            for link in links.drain(..) {
                let destination = site(&link.linked).context("link has no site")?;
                let child = CrawlRequest {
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

    async fn visit(&self, mut job: Job) -> Result<Visit> {
        let helper = self.helper.get().context("fetcher not running")?;
        let store = self.archive_writer()?;
        let keep = &self.keep;
        let name = site(&job.address).context("no site")?;
        let pace = keep.pace(&name, self.policy.site_requests_per_second);
        let still_dispatcher = || keep.dispatcher(&name).ok() == Some(self.endpoint.id());
        let mut candidates: Vec<_> = self
            .neighbours
            .lock()
            .unwrap()
            .direct_ids()
            .filter(|id| *id != self.endpoint.id())
            .collect();
        candidates.retain(|id| self.same_version(*id));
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
                let request =
                    Request::Frontier(Box::new(FrontierRequest::Borrow(Box::new(job.clone()))));
                let address = job.address.clone();
                let reply = timeout_at(until, async move {
                    let _held = (place, conn);
                    timeout(HANDSHAKE, protocol::send(&mut tx, &request)).await??;
                    let visit = Self::loan_reply(&mut rx, id).await?;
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
        let visit = helper.borrow(&store, job).await?;
        slot.finish(visit.2);
        Ok(visit)
    }

    async fn loan_reply(
        rx: &mut iroh::endpoint::RecvStream,
        id: EndpointId,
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
        ensure!(bytes.len() == 64 + record + body);
        let signed = SignedCapture::from_peer(
            id,
            bytes[64..64 + record].to_vec(),
            bytes[..64].try_into()?,
            bytes.slice(64 + record..),
            None,
        )?;
        Ok(Some((page, signed, outcome)))
    }

    pub(super) async fn borrow(
        &self,
        conn: Connection,
        mut tx: SendStream,
        job: Job,
    ) -> Result<()> {
        let name = site(&job.address).context("no site")?;
        let keep = &self.keep;
        let helper = self.helper.get().context("fetcher not running")?;
        let permit = self.fetching.try_lock();
        if permit.is_err()
            || !helper.ready(&name)
            || keep.dispatcher(&name).ok() != Some(conn.remote_id())
            || !super::crawl::willing(&self.capacity())
        {
            tx.write_all(&[0; 4]).await?;
        } else {
            let store = self.archive_writer()?;
            let fetch = async {
                let visit = helper.borrow(&store, job).await?;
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
