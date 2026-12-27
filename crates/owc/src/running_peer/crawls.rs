use super::{
    Reservation, RunningPeer, disk,
    dispatch::{Activity, Crawl, Kept},
    protocol::{MAX_METADATA, blocking},
};
use anyhow::{Context, Result, ensure};
use futures::{
    FutureExt, StreamExt,
    future::{BoxFuture, Shared},
    stream,
};
use owc_control::{CrawlState, CrawlStatus};
use owc_crawl::{
    Report,
    frontier::{MAX_REDIRECTS, Tally},
    work::CaptureReport,
};
use owc_ranking::segment_key;
use owc_store::SavedCrawl;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Mutex, atomic::Ordering},
    time::Duration,
};
use tokio::{
    sync::Notify,
    time::{Instant, timeout},
};

const FRESH: Duration = Duration::from_secs(2);
const RESPONSE: Duration = Duration::from_millis(500);

const FILE: &str = "crawls.json";

#[derive(Clone, Serialize, Deserialize)]
struct Summary {
    crawl: SavedCrawl,
    tally: Tally,
    updated: i64,
    ended: Option<i64>,
    ready: u64,
    #[serde(default)]
    ready_last_known: bool,
}

type Captures = BTreeMap<String, Vec<[u8; 32]>>;

struct Entry {
    checking: Option<Shared<BoxFuture<'static, ()>>>,
    checked: Option<Instant>,
    waiting: Option<owc_crawl::Waiting>,
    captures: Captures,
    summary: Summary,
    streaming: bool,
    missing: Option<(Instant, super::keep::View)>,
    gone: bool,
    last_known: bool,
}

impl Summary {
    fn new(crawl: &SavedCrawl) -> Self {
        Self {
            crawl: crawl.clone(),
            tally: Tally::default(),
            updated: crawl.began,
            ended: None,
            ready: 0,
            ready_last_known: false,
        }
    }

    fn reserved_bytes(&self) -> Result<usize> {
        if self.complete() {
            return Ok(serde_json::to_vec(self)?.len());
        }
        let mut largest = self.clone();
        if self.ended.is_none() {
            let most = self
                .crawl
                .limit
                .saturating_mul(u64::from(MAX_REDIRECTS) + 1);
            largest.tally.captured = most;
            largest.tally.matched = most;
            largest.tally.redirects = most;
            largest.tally.flagged = most;
            largest.tally.lost = false;
            largest.tally.capped = false;
            largest.updated = i64::MIN;
            largest.ended = Some(i64::MIN);
        }
        largest.ready = largest.ready.max(largest.tally.captured);
        largest.ready_last_known = false;
        Ok(serde_json::to_vec(&largest)?.len())
    }

    fn complete(&self) -> bool {
        self.ended.is_some() && !self.ready_last_known && self.ready == self.tally.captured
    }
}

fn make_room(list: &mut Vec<Summary>) -> Result<Vec<String>> {
    let mut bytes = 1;
    for summary in list.iter() {
        bytes += summary.reserved_bytes()? + 1;
    }
    let mut removed = Vec::new();
    while list.len() > 1024 || bytes > MAX_METADATA {
        let (index, _) = list.iter().enumerate().filter(|(_,s)|s.complete())
            .min_by_key(|(_,s)|s.crawl.began)
            .context("Crawl list full. Wait until a crawl finishes and all its captures are ready to query.")?;
        let old = list.swap_remove(index);
        bytes -= old.reserved_bytes()? + 1;
        removed.push(format!("{}/{}", old.crawl.site()?, old.crawl.name));
    }
    Ok(removed)
}

impl Entry {
    fn needs_check(&self) -> bool {
        !self.summary.complete() && self.checked.is_none_or(|at| at.elapsed() >= FRESH)
    }

    fn status(&self, key: &str, peer: &RunningPeer) -> CrawlStatus {
        let summary = &self.summary;
        let crawl = &summary.crawl;
        let tally = &summary.tally;
        let unchecked = self.checking.is_some() || (self.checked.is_some() && self.needs_check());
        let last_known =
            self.last_known || (unchecked && !self.streaming && summary.ended.is_none());
        let reason = if self.gone {
            None
        } else if summary.ended.is_none()
            && let Some(problem) = peer.browser_check().clock_problem
            && peer
                .keep
                .dispatchers(key.split_once('/').unwrap().0)
                .is_empty()
        {
            Some(problem)
        } else {
            self.waiting.map(|reason| reason.to_string()).or_else(|| {
                (last_known && summary.ended.is_none())
                    .then(|| "waiting for a dispatcher".to_owned())
            })
        };
        let state = match summary.ended {
            Some(_) if tally.capped => CrawlState::LimitReached,
            Some(_) => CrawlState::Finished,
            None if self.gone => CrawlState::Gone,
            None if reason.is_some() => CrawlState::Waiting,
            None => CrawlState::Collecting,
        };
        let label = reason.clone().unwrap_or_else(|| state.to_string());
        let ready_last_known = last_known || self.summary.ready_last_known || unchecked;
        let mark = |last| if last { " (last known)" } else { "" };
        let text = format!(
            "{} · {label}\n{} collected{} · {} ready to query{}{}",
            crawl.pattern,
            tally.captured,
            mark(last_known),
            summary.ready,
            mark(ready_last_known),
            crate::format::ended_elsewhere(
                tally.moved.as_ref().map(|url| url.as_str()),
                tally.lost
            )
        );
        CrawlStatus {
            site: key.split_once('/').unwrap().0.into(),
            name: crawl.name.clone(),
            pattern: crawl.pattern.clone(),
            from: crawl.from.clone(),
            limit: crawl.limit,
            began: crawl.began,
            ended: summary.ended,
            updated: summary.updated,
            state,
            reason,
            last_known,
            ready_last_known,
            captures: tally.captured,
            ready_captures: summary.ready,
            places: tally.matched,
            redirects: tally.redirects,
            flagged: tally.flagged,
            moved: tally.moved.as_ref().map(ToString::to_string),
            lost: tally.lost,
            text,
        }
    }
}

#[derive(Default)]
pub(super) struct Crawls {
    entries: Mutex<BTreeMap<String, Entry>>,
    pending: Mutex<BTreeMap<String, Summary>>,
    damaged_list: bool,
    size: Mutex<u64>,
    changed: Notify,
    #[cfg(test)]
    pub(super) checks: std::sync::atomic::AtomicUsize,
}

impl Crawls {
    pub(super) fn open(dir: &Path) -> Result<(Arc<Self>, u64)> {
        let (entries, size) = disk::read_list(&dir.join(FILE), |bytes| {
            let saved: Vec<Summary> = serde_json::from_slice(bytes)?;
            let mut entries = BTreeMap::new();
            for mut summary in saved {
                summary.ready_last_known |= summary.ready != summary.tally.captured;
                let key = format!("{}/{}", summary.crawl.site()?, summary.crawl.name);
                entries.insert(
                    key,
                    Entry {
                        checking: None,
                        checked: None,
                        waiting: None,
                        streaming: false,
                        missing: None,
                        gone: false,
                        captures: Captures::new(),
                        last_known: summary.ended.is_none(),
                        summary,
                    },
                );
            }
            Ok(entries)
        })?;
        Ok((
            Arc::new(Self {
                entries: Mutex::new(entries),
                damaged_list: disk::damaged_lists(dir)?
                    .any(|(path, _)| path.file_stem() == Path::new(FILE).file_stem()),
                size: Mutex::new(size),
                ..Default::default()
            }),
            size,
        ))
    }

    pub(super) fn missing_for_a_minute(
        &self,
        site: &str,
        name: &str,
        board: Option<super::keep::View>,
    ) -> bool {
        let mut entries = self.entries.lock().unwrap();
        let Some(entry) = entries.get_mut(&format!("{site}/{name}")) else {
            return false;
        };
        if let Some(board) = board {
            if let Some((since, previous)) = &entry.missing
                && previous.all_dispatchers(site) == board.all_dispatchers(site)
            {
                return since.elapsed() >= Duration::from_secs(60);
            }
            entry.missing = Some((Instant::now(), board));
        } else {
            entry.missing = None;
        }
        entry.gone = false;
        false
    }

    pub(super) fn keys(&self) -> Vec<String> {
        self.entries.lock().unwrap().keys().cloned().collect()
    }

    fn summaries(&self) -> Vec<Summary> {
        self.entries
            .lock()
            .unwrap()
            .values()
            .map(|entry| entry.summary.clone())
            .collect()
    }

    pub(super) fn reserve_place(&self, key: &str, crawl: &SavedCrawl) -> Result<()> {
        let mut pending = self.pending.lock().unwrap();
        let mut list = self.summaries();
        list.extend(pending.values().cloned());
        let next = Summary::new(crawl);
        list.push(next.clone());
        make_room(&mut list)?;
        pending.insert(key.to_owned(), next);
        Ok(())
    }

    pub(super) fn page(&self, key: &str, page: &CaptureReport) {
        let mut entries = self.entries.lock().unwrap();
        if let Some(entry) = entries.get_mut(key).filter(|e| e.streaming) {
            let (Some(site), Some(id)) = (owc_fetcher::site(&page.address), page.id) else {
                entry.streaming = false;
                entry.last_known = true;
                return;
            };
            let key = segment_key(&site, page.segment());
            entry.captures.entry(key).or_default().push(id);
            let summary = &mut entry.summary;
            summary.ready_last_known = true;
            summary.tally.captured += 1;
            summary.tally.redirects += u64::from(page.redirect.is_some());
            summary.tally.flagged += u64::from(page.redirect.is_none() && page.flag.is_some());
            summary.tally.matched = summary.tally.captured - summary.tally.redirects;
            summary.updated = summary
                .updated
                .max((page.observed_at_millis as i64).saturating_mul(1_000_000));
            self.changed.notify_one();
        }
    }

    pub(super) fn waiting(&self, key: &str, reason: owc_crawl::Waiting) {
        if let Some(e) = self.entries.lock().unwrap().get_mut(key) {
            e.waiting = Some(reason);
            e.streaming = false;
        }
    }

    pub(super) fn disconnected(&self, key: &str) {
        self.pending.lock().unwrap().remove(key);
        if let Some(entry) = self
            .entries
            .lock()
            .unwrap()
            .get_mut(key)
            .filter(|e| e.streaming)
        {
            entry.streaming = false;
            entry.last_known = true;
            self.changed.notify_one();
        }
    }

    pub(super) fn finish(&self, key: &str, report: &Report) {
        let mut entries = self.entries.lock().unwrap();
        if let Some(entry) = entries.get_mut(key).filter(|e| e.streaming)
            && let Some(ended) = report.ended
            && entry.summary.tally.captured == report.captured
        {
            entry.streaming = false;
            let summary = &mut entry.summary;
            summary.ended = Some(ended);
            summary.updated = ended;
            summary.tally.matched = report.places;
            summary.tally.capped = report.ending == owc_crawl::Ending::Capped;
            summary.tally.lost = report.lost;
            summary.tally.moved.clone_from(&report.moved);
            self.changed.notify_one();
        }
    }
}

impl RunningPeer {
    async fn check_crawl(self: &Arc<Self>, key: String) {
        let check = {
            let mut entries = self.crawls.entries.lock().unwrap();
            let Some(entry) = entries.get_mut(&key).filter(|e| e.needs_check()) else {
                return;
            };
            entry
                .checking
                .get_or_insert_with(|| {
                    let peer = self.clone();
                    tokio::spawn(async move {
                        peer.follow_crawl(&key).await;
                        if let Some(entry) = peer.crawls.entries.lock().unwrap().get_mut(&key) {
                            entry.checked = Some(Instant::now());
                            entry.checking = None;
                        }
                    })
                    .map(drop)
                    .boxed()
                    .shared()
                })
                .clone()
        };
        check.await;
    }

    async fn check_list(self: &Arc<Self>) {
        let mut keys: Vec<_> = self
            .crawls
            .entries
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, entry)| entry.needs_check())
            .map(|(key, entry)| (entry.checked, key.clone()))
            .collect();
        keys.sort_by_key(|(checked, _)| *checked);
        stream::iter(keys)
            .for_each_concurrent(super::routes::FANOUT, |(_, key)| self.check_crawl(key))
            .await;
    }

    pub(crate) async fn list_crawls(self: &Arc<Self>) -> Result<Vec<CrawlStatus>> {
        ensure!(
            self.fleets.in_my_fleet(self.endpoint.id()),
            "Not in this fleet."
        );
        let _ = timeout(RESPONSE, self.check_list()).await;
        let mut entries: Vec<_> = self
            .crawls
            .entries
            .lock()
            .unwrap()
            .iter()
            .map(|(key, e)| e.status(key, self))
            .collect();
        entries.sort_by_key(|e| std::cmp::Reverse(e.began));
        Ok(entries)
    }

    pub(crate) async fn crawl_status(self: &Arc<Self>, key: &str) -> Result<CrawlStatus> {
        ensure!(
            self.fleets.in_my_fleet(self.endpoint.id()),
            "Not in this fleet."
        );
        let _ = timeout(RESPONSE, self.check_crawl(key.into())).await;
        self.saved_status(key)
    }

    pub(super) fn saved_status(&self, key: &str) -> Result<CrawlStatus> {
        self.crawls
            .entries
            .lock()
            .unwrap()
            .get(key)
            .map(|e| e.status(key, self))
            .ok_or_else(|| {
                if self.crawls.damaged_list {
                    return owc_control::ControlError::new(
                        owc_control::ErrorCode::CrawlStatusLost,
                        "This crawl’s status was lost when the damaged crawl list was set aside.",
                    )
                    .into();
                }
                owc_control::ControlError::new(
                    owc_control::ErrorCode::CrawlNotListed,
                    "This crawl is not on this computer’s crawl list.",
                )
                .into()
            })
    }
}

impl RunningPeer {
    async fn save_crawls(&self) -> Result<()> {
        let crawls = self.crawls.clone();
        let used = self.used.clone();
        let settings = self.settings.clone();
        blocking(move || {
            let mut size = crawls.size.lock().unwrap();
            let mut list = crawls.summaries();
            let removed = make_room(&mut list)?;
            let bytes = serde_json::to_vec(&list)?.len();
            let reservation = Reservation::new(&used, &settings, bytes as u64)?;
            disk::save(&settings.dir.join(FILE), &list)?;
            reservation.commit(bytes as u64);
            used.fetch_sub(*size, Ordering::Relaxed);
            *size = bytes as u64;
            let mut entries = crawls.entries.lock().unwrap();
            for key in removed {
                entries.remove(&key);
            }
            Ok(())
        })
        .await?
    }

    pub(super) async fn start_following(&self, key: &str, crawl: &SavedCrawl) -> Result<()> {
        {
            let mut pending = self.crawls.pending.lock().unwrap();
            let summary = pending.remove(key).unwrap_or_else(|| Summary::new(crawl));
            self.crawls.entries.lock().unwrap().insert(
                key.into(),
                Entry {
                    summary,
                    checking: None,
                    checked: None,
                    waiting: None,
                    streaming: true,
                    missing: None,
                    gone: false,
                    captures: Captures::new(),
                    last_known: false,
                },
            );
        }
        if let Err(error) = self.save_crawls().await {
            self.crawls.entries.lock().unwrap().remove(key);
            return Err(error);
        }
        Ok(())
    }

    async fn catch_up(&self, key: &str, summary: Summary) {
        let (site, name) = key.split_once('/').unwrap();
        let state = self
            .first_dispatch(site, name, |state| {
                state.crawl == summary.crawl && (summary.ended.is_none() || state.end.is_some())
            })
            .await;
        self.record_progress(key, state);
    }

    pub(super) fn record_progress(&self, key: &str, result: Result<Option<(Crawl, Activity)>>) {
        let gone = matches!(result, Ok(None));
        let state = result.ok().flatten();
        let mut captures = Captures::new();
        if let Some((state, _)) = &state {
            for (address, id) in &state.checkpoint.visited {
                if let Some(kept) = id {
                    let (id, segment) = match kept {
                        Kept::First(id) => (id, 0),
                        Kept::Later(id, segment) => (id, *segment),
                    };
                    let Some(site) = address.parse().ok().as_ref().and_then(owc_fetcher::site)
                    else {
                        if let Some(entry) = self.crawls.entries.lock().unwrap().get_mut(key) {
                            entry.last_known = true;
                        }
                        return;
                    };
                    let key = segment_key(&site, segment);
                    captures.entry(key).or_default().push(*id.as_bytes());
                }
            }
        }
        let mut entries = self.crawls.entries.lock().unwrap();
        let Some(entry) = entries.get_mut(key) else {
            return;
        };
        if entry.summary.ended.is_some()
            && state.as_ref().is_none_or(|(crawl, _)| crawl.end.is_none())
        {
            return;
        }
        entry.gone = gone;
        entry.last_known = entry.summary.ended.is_none();
        entry.waiting = None;
        if let Some((state, activity)) = state {
            let tally = state.checkpoint.tally();
            entry.waiting = match activity {
                Activity::Waiting(reason) if state.end.is_none() => Some(reason),
                _ => None,
            };
            entry.last_known = state.end.is_none() && !matches!(activity, Activity::Collecting);
            if entry.last_known && tally.captured < entry.summary.tally.captured {
                return;
            }
            if tally.captured == 0 {
                entry.summary.ready = 0;
                entry.summary.ready_last_known = false;
            } else if entry.captures != captures {
                entry.summary.ready_last_known = true;
            }
            entry.captures = captures;
            entry.summary = Summary {
                ready: entry.summary.ready,
                ready_last_known: entry.summary.ready_last_known,
                crawl: state.crawl,
                updated: state.checkpoint.clock.max(entry.summary.crawl.began),
                ended: state.end.map(|note| note.ended),
                tally,
            };
            self.crawls.changed.notify_one();
        }
    }

    async fn ready_to_query(&self, captures: &Captures) -> Result<(u64, bool)> {
        let mut total = 0;
        let mut partial = false;
        let board = self.keep.board();
        for (key, ids) in captures {
            let planned = board.indexes(key);
            let (_, unanswered) =
                board.try_now(owc_ranking::Job::Index, key, owc_ranking::Purpose::Handover);
            let mut failed = std::collections::BTreeSet::new();
            let mut ready = None;
            for id in board.read_indexers(key.as_bytes()) {
                match self.index_progress(id, key, ids).await {
                    Ok(count) => {
                        let rank = planned.iter().position(|&other| other == id);
                        let higher_unanswered = rank.is_none_or(|rank| {
                            planned[..rank]
                                .iter()
                                .any(|other| unanswered.contains(other) || failed.contains(other))
                        });
                        if rank.is_none() || (count < ids.len() as u64 && higher_unanswered) {
                            partial = true;
                        }
                        ready = Some(count);
                        break;
                    }
                    Err(error) if error.is::<super::protocol::NoAnswer>() => {
                        failed.insert(id);
                    }
                    Err(_) => {}
                }
            }
            total += ready.context("no indexer answered")?;
        }
        Ok((total, partial))
    }

    pub(super) async fn follow_crawl(&self, key: &str) {
        #[cfg(test)]
        self.crawls.checks.fetch_add(1, Ordering::Relaxed);
        let catch_up = {
            let entries = self.crawls.entries.lock().unwrap();
            let Some(e) = entries.get(key) else { return };
            if e.summary.complete() {
                return;
            }
            (!e.streaming && (e.summary.ended.is_none() || e.captures.is_empty()))
                .then(|| e.summary.clone())
        };
        if let Some(summary) = catch_up {
            self.catch_up(key, summary).await;
        }
        let captures = {
            let entries = self.crawls.entries.lock().unwrap();
            let Some(e) = entries.get(key) else { return };
            if e.last_known || e.captures.is_empty() {
                return;
            }
            e.captures.clone()
        };
        let ready = self.ready_to_query(&captures).await;
        #[cfg(test)]
        drop(self.reply_gate.lock().await);
        let mut entries = self.crawls.entries.lock().unwrap();
        let Some(entry) = entries.get_mut(key) else {
            return;
        };
        let changed = captures != entry.captures;
        if changed
            && !captures.iter().all(|(site, ids)| {
                entry
                    .captures
                    .get(site)
                    .is_some_and(|current| current.starts_with(ids))
            })
        {
            return;
        }
        let (ready, partial) = match ready {
            Ok((count, partial)) => (Ok(count), partial),
            Err(error) => (Err(error), true),
        };
        let last_known = ready.is_err() || partial || changed;
        if entry.summary.ready_last_known != last_known {
            entry.summary.ready_last_known = last_known;
            self.crawls.changed.notify_one();
        }
        if let Ok(ready) = ready {
            if entry.summary.ready != ready {
                entry.summary.ready = ready;
                self.crawls.changed.notify_one();
            }
            if entry.summary.complete() {
                entry.captures.clear();
            }
        }
    }

    pub(super) async fn follow_crawls(&self) {
        loop {
            self.crawls.changed.notified().await;
            tokio::time::sleep(Duration::from_millis(250)).await;
            if let Err(error) = self.save_crawls().await {
                tracing::warn!(%error,"could not save the crawl list");
            }
        }
    }
}
