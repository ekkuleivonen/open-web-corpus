use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use async_trait::async_trait;
use bytes::Bytes;
use iroh::EndpointId;
use minicbor::bytes::ByteArray;
use owc_control::{CaptureEvent, CrawlReport};
use owc_crawl::{CrawlRequest, Pattern, Signal};
use owc_fetcher::{AddressCheck, Capture, Fetcher, Lookup};
use owc_logs::Line;
use owc_pack::writer::capture_site;
use owc_parse::{Format, ParseProgram, normal_form, refresh_address, resolve};
use owc_store::record::{CaptureRecord, header, sha256, signed_message};
use owc_store::{SignedCapture, first_header, readable};
use rusqlite::{Connection, OptionalExtension, params};
use tokio::sync::{Notify, mpsc, watch};
use tokio::time::{Instant, timeout};
use url::Url;

use super::protocol::{GossipMsg, RpcReply, RpcRequest, UrlOutcome, crawl_open_signing_bytes};
use super::{Mesh, MeshConfig, now_ms, now_secs};

const LEASE_BATCH: u32 = 2;
const MAX_LEASE_URLS: u32 = 8;
const MAX_REMOTE_CRAWL_WORKERS: usize = 4;
const MAX_REDIRECT_HOPS: usize = 10;
const MAX_CRAWL_ID_LEN: usize = 128;

#[async_trait]
pub trait PageFetcher: Send + Sync {
    async fn fetch(&self, url: &Url) -> Capture;
}

#[async_trait]
impl<L, C> PageFetcher for Fetcher<L, C>
where
    L: Lookup + Send + Sync + 'static,
    C: AddressCheck + Send + Sync + 'static,
{
    async fn fetch(&self, url: &Url) -> Capture {
        Fetcher::fetch(self, url).await
    }
}

pub(crate) struct CrawlEngine {
    coordinators: Mutex<HashMap<String, Arc<Coordinator>>>,
    active_workers: Mutex<HashSet<String>>,
    active_patterns: Mutex<Vec<Arc<str>>>,
    next_id: AtomicU64,
}

impl Default for CrawlEngine {
    fn default() -> Self {
        Self {
            coordinators: Mutex::new(HashMap::new()),
            active_workers: Mutex::new(HashSet::new()),
            active_patterns: Mutex::new(Vec::new()),
            next_id: AtomicU64::new(1),
        }
    }
}

impl CrawlEngine {
    pub(crate) fn active_count(&self) -> u32 {
        self.active_patterns.lock().unwrap().len() as u32
    }

    pub(crate) fn active_patterns(&self) -> Vec<String> {
        self.active_patterns
            .lock()
            .unwrap()
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    pub(crate) fn coordinator(&self, crawl_id: &str) -> Option<Arc<Coordinator>> {
        self.coordinators.lock().unwrap().get(crawl_id).cloned()
    }

    #[cfg(test)]
    pub(crate) fn active_worker_count(&self) -> usize {
        self.active_workers.lock().unwrap().len()
    }
}

struct ActivePatternGuard<'a>(&'a CrawlEngine, Arc<str>);

impl Drop for ActivePatternGuard<'_> {
    fn drop(&mut self) {
        self.0
            .active_patterns
            .lock()
            .unwrap()
            .retain(|p| !Arc::ptr_eq(p, &self.1));
    }
}

pub(crate) struct Coordinator {
    pattern: Pattern,
    pattern_str: String,
    limit: u64,
    lease_ttl_ms: u64,
    lease_wait: Duration,
    host_pace_ms: u64,
    db_path: PathBuf,
    db: Mutex<Option<Connection>>,
    done_count: AtomicU64,
    finished: AtomicBool,
    cancelled: watch::Receiver<Signal>,
    notify: Notify,
    progress: Mutex<Option<mpsc::Sender<CaptureEvent>>>,
}

impl Drop for Coordinator {
    fn drop(&mut self) {
        if let Ok(mut slot) = self.db.lock() {
            slot.take();
        }
        let _ = fs::remove_file(&self.db_path);
        let mut wal = self.db_path.as_os_str().to_os_string();
        wal.push("-wal");
        let _ = fs::remove_file(wal);
        let mut shm = self.db_path.as_os_str().to_os_string();
        shm.push("-shm");
        let _ = fs::remove_file(shm);
    }
}

impl Coordinator {
    pub(crate) fn open(
        dir: &Path,
        crawl_id: &str,
        pattern_str: String,
        request: CrawlRequest,
        config: &MeshConfig,
        cancelled: watch::Receiver<Signal>,
        progress: Option<mpsc::Sender<CaptureEvent>>,
    ) -> Result<Arc<Self>, String> {
        let crawls_dir = dir.join("crawls");
        fs::create_dir_all(&crawls_dir).map_err(|e| e.to_string())?;
        let db_path = crawls_dir.join(format!("{crawl_id}.sqlite"));
        let conn = Connection::open(&db_path).map_err(|e| e.to_string())?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;
             CREATE TABLE IF NOT EXISTS crawl_urls (
                 url TEXT PRIMARY KEY,
                 host TEXT NOT NULL,
                 status TEXT NOT NULL,
                 leased_by BLOB,
                 leased_until INTEGER
             );
             CREATE INDEX IF NOT EXISTS idx_crawl_urls_status ON crawl_urls (status, leased_until);
             CREATE TABLE IF NOT EXISTS host_pace (
                 host TEXT PRIMARY KEY,
                 next_at INTEGER NOT NULL
             );",
        )
        .map_err(|e| e.to_string())?;
        let seed = normal_form(&request.from.unwrap_or_else(|| request.pattern.start()));
        conn.execute(
            "INSERT OR IGNORE INTO crawl_urls (url, host, status) VALUES (?1, ?2, 'pending')",
            params![seed.as_str(), seed.host_str().unwrap_or_default()],
        )
        .map_err(|e| e.to_string())?;
        Ok(Arc::new(Self {
            pattern: request.pattern,
            pattern_str,
            limit: request.limit,
            lease_ttl_ms: config.lease_ttl_ms,
            lease_wait: config.lease_wait,
            host_pace_ms: config.host_pace_ms,
            db_path,
            db: Mutex::new(Some(conn)),
            done_count: AtomicU64::new(0),
            finished: AtomicBool::new(false),
            cancelled,
            notify: Notify::new(),
            progress: Mutex::new(progress),
        }))
    }

    fn is_cancelled(&self) -> bool {
        *self.cancelled.borrow() != Signal::Running
    }

    pub(crate) fn try_lease(
        &self,
        worker: EndpointId,
        max_urls: u32,
        now: u64,
    ) -> rusqlite::Result<(Vec<String>, bool)> {
        if self.finished.load(Ordering::Acquire) || self.is_cancelled() {
            return Ok((Vec::new(), true));
        }
        let done = self.done_count.load(Ordering::Acquire);
        if done >= self.limit {
            self.finished.store(true, Ordering::Release);
            self.notify.notify_waiters();
            return Ok((Vec::new(), true));
        }
        let mut slot = self.db.lock().unwrap();
        let Some(conn) = slot.as_mut() else {
            return Ok((Vec::new(), true));
        };
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE crawl_urls SET status = 'pending', leased_by = NULL, leased_until = NULL
             WHERE status = 'leased' AND leased_until <= ?1",
            params![now],
        )?;
        let leased: u64 = tx.query_row(
            "SELECT COUNT(*) FROM crawl_urls WHERE status = 'leased'",
            [],
            |r| r.get(0),
        )?;
        let pending: u64 = tx.query_row(
            "SELECT COUNT(*) FROM crawl_urls WHERE status = 'pending'",
            [],
            |r| r.get(0),
        )?;
        if pending == 0 && leased == 0 {
            tx.commit()?;
            self.finished.store(true, Ordering::Release);
            self.notify.notify_waiters();
            return Ok((Vec::new(), true));
        }
        let want = u64::from(max_urls.clamp(1, MAX_LEASE_URLS))
            .min(self.limit.saturating_sub(done.saturating_add(leased)))
            as usize;
        if want == 0 {
            tx.commit()?;
            return Ok((Vec::new(), false));
        }
        let lease_until = now.saturating_add(self.lease_ttl_ms);
        let mut urls = Vec::with_capacity(want);
        if self.host_pace_ms > 0 {
            let mut pick = tx.prepare(
                "SELECT u.url, u.host FROM crawl_urls u
                 LEFT JOIN host_pace p ON p.host = u.host
                 WHERE u.status = 'pending' AND (p.next_at IS NULL OR p.next_at <= ?1)
                 ORDER BY u.rowid ASC LIMIT 1",
            )?;
            let mut mark = tx.prepare(
                "UPDATE crawl_urls SET status = 'leased', leased_by = ?1, leased_until = ?2
                 WHERE url = ?3 AND status = 'pending'",
            )?;
            let mut pace = tx.prepare(
                "INSERT INTO host_pace (host, next_at) VALUES (?1, ?2)
                 ON CONFLICT(host) DO UPDATE SET next_at = excluded.next_at",
            )?;
            for _ in 0..want {
                let next: Option<(String, String)> = pick
                    .query_row(params![now], |r| Ok((r.get(0)?, r.get(1)?)))
                    .optional()?;
                let Some((url, host)) = next else {
                    break;
                };
                if mark.execute(params![worker.as_bytes().as_slice(), lease_until, &url])? > 0 {
                    pace.execute(params![host, now.saturating_add(self.host_pace_ms)])?;
                    urls.push(url);
                }
            }
        } else {
            let rows: Vec<String> = {
                let mut stmt = tx.prepare(
                    "SELECT url FROM crawl_urls
                     WHERE status = 'pending'
                     ORDER BY rowid ASC LIMIT ?1",
                )?;
                let mapped = stmt.query_map(params![want as i64], |r| r.get(0))?;
                mapped.collect::<rusqlite::Result<Vec<String>>>()?
            };
            let mut mark = tx.prepare(
                "UPDATE crawl_urls SET status = 'leased', leased_by = ?1, leased_until = ?2
                 WHERE url = ?3 AND status = 'pending'",
            )?;
            for url in rows {
                if mark.execute(params![worker.as_bytes().as_slice(), lease_until, &url])? > 0 {
                    urls.push(url);
                }
            }
        }
        tx.commit()?;
        Ok((urls, false))
    }

    pub(crate) async fn lease(&self, worker: EndpointId, max_urls: u32) -> RpcReply {
        let (urls, done) = self
            .try_lease(worker, max_urls, now_ms())
            .unwrap_or((Vec::new(), false));
        if !urls.is_empty() || done {
            return RpcReply::CrawlLeaseReply {
                urls,
                pattern: self.pattern_str.clone(),
                done,
            };
        }
        let mut cancel = self.cancelled.clone();
        let _ = timeout(self.lease_wait, async {
            tokio::select! {
                _ = self.notify.notified() => {}
                _ = cancel.wait_for(|s| *s != Signal::Running) => {}
            }
        })
        .await;
        let (urls, done) = self
            .try_lease(worker, max_urls, now_ms())
            .unwrap_or((Vec::new(), false));
        RpcReply::CrawlLeaseReply {
            urls,
            pattern: self.pattern_str.clone(),
            done,
        }
    }

    pub(crate) fn complete(&self, worker: EndpointId, outcomes: Vec<UrlOutcome>) -> RpcReply {
        let mut events = Vec::with_capacity(outcomes.len());
        {
            let slot = self.db.lock().unwrap();
            let Some(conn) = slot.as_ref() else {
                return RpcReply::CrawlCompleteAck { done: true };
            };
            for outcome in outcomes {
                let updated = conn
                    .execute(
                        "UPDATE crawl_urls SET status = 'done', leased_by = NULL, leased_until = NULL
                         WHERE url = ?1 AND status = 'leased' AND leased_by = ?2",
                        params![&outcome.url, worker.as_bytes().as_slice()],
                    )
                    .is_ok_and(|n| n > 0);
                if !updated {
                    continue;
                }
                self.done_count.fetch_add(1, Ordering::AcqRel);
                events.push(CaptureEvent {
                    observed_at_millis: now_ms(),
                    http_status: outcome.http_status,
                    flag: outcome.flag,
                    url: outcome.url,
                });
                if self.pattern.has_wildcard() {
                    for link in outcome.discovered_links {
                        if let Ok(parsed) = Url::parse(&link) {
                            let norm = normal_form(&parsed);
                            if self.pattern.matches(&norm) {
                                let _ = conn.execute(
                                    "INSERT OR IGNORE INTO crawl_urls (url, host, status) VALUES (?1, ?2, 'pending')",
                                    params![norm.as_str(), norm.host_str().unwrap_or_default()],
                                );
                            }
                        }
                    }
                }
            }
            let remaining: u64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM crawl_urls WHERE status != 'done'",
                    [],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            if self.done_count.load(Ordering::Acquire) >= self.limit || remaining == 0 {
                self.finished.store(true, Ordering::Release);
            }
        }
        if !events.is_empty() {
            let mut slot = self.progress.lock().unwrap();
            if let Some(tx) = slot.as_ref()
                && events.into_iter().any(|ev| tx.try_send(ev).is_err())
            {
                *slot = None;
            }
        }
        self.notify.notify_waiters();
        RpcReply::CrawlCompleteAck {
            done: self.finished.load(Ordering::Acquire) || self.is_cancelled(),
        }
    }
}

impl Mesh {
    pub async fn start_crawl(
        self: &Arc<Self>,
        pattern_str: String,
        request: CrawlRequest,
        progress: Option<mpsc::Sender<CaptureEvent>>,
        cancel: watch::Receiver<Signal>,
    ) -> Result<CrawlReport, String> {
        let p = Arc::<str>::from(pattern_str.as_str());
        self.crawl
            .active_patterns
            .lock()
            .unwrap()
            .push(Arc::clone(&p));
        let _active = ActivePatternGuard(&self.crawl, p);
        let crawl_id = format!(
            "c{}-{}-{}",
            now_ms(),
            self.crawl.next_id.fetch_add(1, Ordering::Relaxed),
            self.peer_id()
        );
        let coord = Coordinator::open(
            &self.dir,
            &crawl_id,
            pattern_str.clone(),
            request,
            &self.config,
            cancel.clone(),
            progress,
        )?;
        self.logs.write(
            Line::new("crawl_started")
                .text("crawl", &crawl_id)
                .text("pattern", &pattern_str),
        );
        self.crawl
            .coordinators
            .lock()
            .unwrap()
            .insert(crawl_id.clone(), Arc::clone(&coord));
        let sig = self.key.sign(&crawl_open_signing_bytes(
            self.network.network_id(),
            &crawl_id,
            self.peer_id(),
        ));
        let _ = self
            .broadcast_gossip(&GossipMsg::CrawlOpen {
                crawl_id: crawl_id.clone(),
                coordinator: ByteArray::from(*self.peer_id().as_bytes()),
                signature: ByteArray::from(sig.to_bytes()),
            })
            .await;

        let started = Instant::now();
        self.run_crawl_worker(crawl_id.clone(), self.peer_id(), cancel.clone())
            .await;

        self.crawl.coordinators.lock().unwrap().remove(&crawl_id);
        let captured = coord.done_count.load(Ordering::Acquire);
        let capped = captured >= coord.limit;
        let cancelled = coord.is_cancelled();
        drop(coord);
        let ending = if cancelled {
            "cancelled"
        } else if capped {
            "capped"
        } else {
            "finished"
        };
        self.logs.write(
            Line::new("crawl_ended")
                .text("crawl", &crawl_id)
                .text("ending", ending)
                .number("captured", captured)
                .took(started.elapsed()),
        );
        if cancelled {
            return Err(if *cancel.borrow() == Signal::Cancel {
                "crawl cancelled".to_owned()
            } else {
                "peer is stopping".to_owned()
            });
        }
        Ok(CrawlReport {
            crawl: crawl_id,
            captured,
            capped,
            carried_on: false,
            pattern: pattern_str,
        })
    }

    pub(crate) fn spawn_remote_crawl_worker(
        self: &Arc<Self>,
        crawl_id: String,
        coordinator: EndpointId,
    ) {
        if coordinator == self.peer_id() || crawl_id.is_empty() || crawl_id.len() > MAX_CRAWL_ID_LEN
        {
            return;
        }
        {
            let mut workers = self.crawl.active_workers.lock().unwrap();
            if workers.len() >= MAX_REMOTE_CRAWL_WORKERS || !workers.insert(crawl_id.clone()) {
                return;
            }
        }
        let mesh = Arc::clone(self);
        let (_, cancel_rx) = watch::channel(Signal::Running);
        tokio::spawn(async move {
            mesh.run_crawl_worker(crawl_id.clone(), coordinator, cancel_rx)
                .await;
            mesh.crawl.active_workers.lock().unwrap().remove(&crawl_id);
        });
    }

    async fn store_capture(
        &self,
        crawl_id: &str,
        url: &Url,
        capture: Capture,
        batch_sites: &mut HashSet<String>,
        touched_sites: &mut HashSet<String>,
    ) -> (CaptureRecord, Option<u16>, Option<String>, Option<Url>) {
        self.log_fetch(crawl_id, url, &capture);
        let record = self.build_record(crawl_id, url, &capture);
        let http_status = capture.http_status;
        let flag = capture.flag.map(|f| f.as_str().to_owned());
        let redirect = capture.redirect_url.clone();
        if let Ok(site) = capture_site(&record) {
            batch_sites.insert(site.clone());
            touched_sites.insert(site);
        }
        if let Ok(signed) = self.sign_record(record.clone(), capture.body) {
            let sealed = self
                .pack_writer
                .lock()
                .await
                .push(&signed, now_secs())
                .await
                .ok()
                .flatten();
            if let Some(manifest) = sealed {
                self.publish_sealed_pack(manifest).await;
            }
        }
        (record, http_status, flag, redirect)
    }

    async fn run_crawl_worker(
        self: &Arc<Self>,
        crawl_id: String,
        coordinator: EndpointId,
        cancel: watch::Receiver<Signal>,
    ) {
        let shutdown = self.shutdown_tx.subscribe();
        let idle_budget =
            Duration::from_millis(self.config.lease_ttl_ms.saturating_mul(2).max(10_000));
        let mut idle_since: Option<Instant> = None;
        let mut touched_sites: HashSet<String> = HashSet::new();
        while *cancel.borrow() == Signal::Running && !*shutdown.borrow() {
            let reply = if coordinator == self.peer_id() {
                let Some(c) = self.crawl.coordinator(&crawl_id) else {
                    break;
                };
                Ok(c.lease(self.peer_id(), LEASE_BATCH).await)
            } else {
                self.rpc(
                    coordinator,
                    RpcRequest::CrawlLease {
                        crawl_id: crawl_id.clone(),
                        max_urls: LEASE_BATCH,
                    },
                )
                .await
            };
            let Ok(RpcReply::CrawlLeaseReply {
                urls,
                pattern,
                done,
            }) = reply
            else {
                break;
            };
            if done {
                break;
            }
            if urls.is_empty() {
                if coordinator != self.peer_id() {
                    let started = idle_since.get_or_insert_with(Instant::now);
                    if started.elapsed() >= idle_budget {
                        break;
                    }
                }
                continue;
            }
            idle_since = None;
            let parsed_pattern = Pattern::parse(&pattern).ok();
            let has_wildcard = parsed_pattern.as_ref().is_some_and(Pattern::has_wildcard);
            let mut batch_sites = HashSet::new();
            let mut outcomes = Vec::with_capacity(urls.len());
            for url_str in urls {
                if *cancel.borrow() != Signal::Running || *shutdown.borrow() {
                    break;
                }
                let Ok(url) = Url::parse(&url_str) else {
                    outcomes.push(UrlOutcome {
                        url: url_str,
                        ok: false,
                        http_status: None,
                        flag: Some("invalid_url".to_owned()),
                        discovered_links: Vec::new(),
                    });
                    continue;
                };
                if has_wildcard {
                    let capture = self.fetcher.fetch(&url).await;
                    let record = self.build_record(&crawl_id, &url, &capture);
                    let discovered_links = match &parsed_pattern {
                        Some(pat) => {
                            extract_links(&self.parse_program, &record, &url, &capture, pat).await
                        }
                        None => Vec::new(),
                    };
                    let (_, http_status, flag, _) = self
                        .store_capture(
                            &crawl_id,
                            &url,
                            capture,
                            &mut batch_sites,
                            &mut touched_sites,
                        )
                        .await;
                    let ok = flag.is_none();
                    outcomes.push(UrlOutcome {
                        url: url_str,
                        ok,
                        http_status,
                        flag,
                        discovered_links,
                    });
                } else {
                    let mut current = url;
                    let mut seen_hops = HashSet::from([normal_form(&current)]);
                    let mut last_status = None;
                    let mut last_flag = None;
                    for hop in 0..=MAX_REDIRECT_HOPS {
                        if *cancel.borrow() != Signal::Running || *shutdown.borrow() {
                            break;
                        }
                        let capture = self.fetcher.fetch(&current).await;
                        let (_, http_status, flag, redirect) = self
                            .store_capture(
                                &crawl_id,
                                &current,
                                capture,
                                &mut batch_sites,
                                &mut touched_sites,
                            )
                            .await;
                        last_status = http_status;
                        last_flag = flag;
                        if let Some(next) = redirect
                            && hop < MAX_REDIRECT_HOPS
                            && matches!(next.scheme(), "http" | "https")
                        {
                            let norm = normal_form(&next);
                            if seen_hops.insert(norm.clone()) {
                                current = norm;
                                continue;
                            }
                        }
                        break;
                    }
                    let ok = last_flag.is_none();
                    outcomes.push(UrlOutcome {
                        url: url_str,
                        ok,
                        http_status: last_status,
                        flag: last_flag,
                        discovered_links: Vec::new(),
                    });
                }
            }
            if outcomes.is_empty() {
                continue;
            }
            if coordinator != self.peer_id() {
                self.flush_pack_sites(batch_sites.into_iter().collect())
                    .await;
            }
            let ack = if coordinator == self.peer_id() {
                match self.crawl.coordinator(&crawl_id) {
                    Some(c) => Ok(c.complete(self.peer_id(), outcomes)),
                    None => break,
                }
            } else {
                self.rpc(
                    coordinator,
                    RpcRequest::CrawlComplete {
                        crawl_id: crawl_id.clone(),
                        outcomes,
                    },
                )
                .await
            };
            if matches!(ack, Ok(RpcReply::CrawlCompleteAck { done: true }) | Err(_)) {
                break;
            }
        }
        self.flush_pack_sites(touched_sites.into_iter().collect())
            .await;
    }

    fn log_fetch(&self, crawl_id: &str, url: &Url, capture: &Capture) {
        let site = owc_fetcher::site(url).unwrap_or_default();
        let mut line = Line::new("fetch")
            .text("crawl", crawl_id)
            .text("site", &site)
            .text("address", url.as_str());
        if let Some(status) = capture.http_status {
            line = line.number("status", u64::from(status));
        }
        if let Some(flag) = capture.flag {
            line = line.text("problem", flag.as_str());
        }
        self.logs
            .write(line.millis("waited_ms", capture.waited).took(capture.took));
    }

    fn build_record(&self, crawl_id: &str, url: &Url, capture: &Capture) -> CaptureRecord {
        let observed_at = capture
            .observed_at
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as i64);
        let mut record = CaptureRecord::new(url.as_str(), observed_at, crawl_id);
        record.requested_url = url.to_string();
        record.http_status = capture.http_status;
        record.flag = capture.flag.map(|f| f.as_str().to_owned());
        record.request_headers = capture
            .request_headers
            .iter()
            .map(|(n, v)| header(n.as_str().as_bytes(), v.as_bytes()))
            .collect();
        record.response_headers = capture
            .response_headers
            .iter()
            .map(|(n, v)| header(n.as_str().as_bytes(), v.as_bytes()))
            .collect();
        record.redirect_url = capture.redirect_url.as_ref().map(Url::to_string);
        record.media_type = capture.media_type.clone();
        record.format = capture.format.map(|f| f.as_str().to_owned());
        record.byte_length = capture
            .document
            .as_deref()
            .map(|d| d.len() as u64)
            .or(capture.byte_length);
        record.response_time = capture
            .http_status
            .map(|_| u64::try_from(capture.took.as_millis()).unwrap_or(u64::MAX));
        record.body_sha256 = capture.body.as_deref().map(|b| sha256(b).into());
        record.fingerprint = capture.document.as_deref().map(|d| sha256(d).into());
        let binding = self.fleets.own.binding;
        record.peer = (*self.key.public().as_bytes()).into();
        record.fleet_id = (*binding.fleet_id.as_bytes()).into();
        record.network_id = binding.network_id.into();
        record.fleet_signature = binding.signature.to_bytes().into();
        record
    }

    fn sign_record(
        &self,
        record: CaptureRecord,
        body: Option<Bytes>,
    ) -> std::io::Result<SignedCapture> {
        let encoded = record.encode();
        let signature = self.key.sign(&signed_message(&encoded)).to_bytes();
        SignedCapture::from_peer(
            self.key.public(),
            encoded,
            signature,
            body.unwrap_or_default(),
            None,
        )
    }
}

async fn extract_links(
    parse_program: &ParseProgram,
    record: &CaptureRecord,
    page: &Url,
    capture: &Capture,
    pattern: &Pattern,
) -> Vec<String> {
    let mut found: Vec<Url> = capture.redirect_url.iter().cloned().collect();
    if let Some(raw) = first_header(record, b"refresh")
        && let Some(addr) = refresh_address(&String::from_utf8_lossy(raw))
        && let Some(resolved) = resolve(page, addr)
    {
        found.push(resolved);
    }
    if let Some(input) = readable(record, capture.document.as_deref())
        .filter(|r| matches!(r.format, Format::Html | Format::Xml))
    {
        let (doc, fmt, ct, program, page_url) = (
            input.document.to_vec(),
            input.format,
            input.content_type,
            parse_program.clone(),
            page.clone(),
        );
        if let Ok(Ok(Ok(rows))) =
            tokio::task::spawn_blocking(move || program.parse(&doc, fmt, ct.as_deref(), &page_url))
                .await
        {
            found.extend(rows.links.into_iter().map(|l| l.resolved));
        }
    }
    let mut seen = HashSet::new();
    found
        .into_iter()
        .map(|u| normal_form(&u))
        .filter(|u| pattern.matches(u))
        .map(|u| u.to_string())
        .filter(|s| seen.insert(s.clone()))
        .collect()
}
