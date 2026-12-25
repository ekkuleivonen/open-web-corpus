use super::{
    Replication, Reservation, disk,
    protocol::{MAX_METADATA, blocking},
};
use anyhow::{Context, Result, ensure};
use futures::{StreamExt, stream};
use owc_crawl::{Report, frontier::Tally, work::CaptureReport};
use owc_ranking::{place_of_address, segment_key, segment_of_place};
use owc_store::SavedCrawl;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    path::Path,
    sync::{Arc, Mutex, atomic::Ordering},
    time::Duration,
};
use tokio::sync::Notify;

const FILE: &str = "crawls.json";

#[derive(Clone, Serialize, Deserialize)]
struct Summary {
    crawl: SavedCrawl,
    tally: Tally,
    updated: i64,
    ended: Option<i64>,
    ready: u64,
}

type Captures = BTreeMap<String, Vec<(u64, [u8; 32])>>;

struct Entry {
    waiting: Option<owc_crawl::Waiting>,
    captures: Captures,
    ready_last_known: bool,
    summary: Summary,
    streaming: bool,
    last_known: bool,
}

#[derive(Default)]
pub(super) struct Crawls {
    entries: Mutex<BTreeMap<String, Entry>>,
    size: Mutex<u64>,
    changed: Notify,
}

impl Crawls {
    pub(super) fn open(dir: &Path) -> Result<(Arc<Self>, u64)> {
        let file = dir.join(FILE);
        let size = if file.try_exists()? {
            fs::metadata(&file)?.len()
        } else {
            0
        };
        ensure!(size <= MAX_METADATA as u64, "crawl list is too large");
        let saved: Vec<Summary> = disk::read(&file)?;
        let mut entries = BTreeMap::new();
        for summary in saved {
            let key = format!("{}/{}", summary.crawl.site()?, summary.crawl.name);
            entries.insert(
                key,
                Entry {
                    waiting: None,
                    streaming: false,
                    captures: Captures::new(),
                    ready_last_known: summary.ready != summary.tally.captured,
                    last_known: summary.ended.is_none(),
                    summary,
                },
            );
        }
        Ok((
            Arc::new(Self {
                entries: Mutex::new(entries),
                size: Mutex::new(size),
                changed: Notify::new(),
            }),
            size,
        ))
    }

    pub(super) fn page(&self, key: &str, page: &CaptureReport) {
        let mut entries = self.entries.lock().unwrap();
        if let Some(entry) = entries.get_mut(key).filter(|e| e.streaming) {
            let (Some(site), Some(id)) = (owc_fetcher::site(&page.address), page.id) else {
                entry.streaming = false;
                entry.last_known = true;
                return;
            };
            entry
                .captures
                .entry(site)
                .or_default()
                .push((place_of_address(page.address.as_str()), id));
            let summary = &mut entry.summary;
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

    #[cfg(test)]
    pub(super) fn reason(&self, key: &str) -> Option<owc_crawl::Waiting> {
        self.entries.lock().unwrap()[key].waiting
    }

    pub(super) fn disconnected(&self, key: &str) {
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

    #[cfg(test)]
    pub(super) fn readiness(&self, key: &str) -> (u64, bool) {
        let entries = self.entries.lock().unwrap();
        let entry = &entries[key];
        (entry.summary.ready, entry.ready_last_known)
    }

    #[cfg(test)]
    pub(super) fn count(&self, key: &str) -> Option<(u64, bool, bool)> {
        self.entries.lock().unwrap().get(key).map(|e| {
            (
                e.summary.tally.captured,
                e.summary.ended.is_some(),
                e.last_known,
            )
        })
    }
}

impl Replication {
    async fn save_crawls(&self) -> Result<()> {
        let crawls = self.crawls.clone();
        let used = self.used.clone();
        let settings = self.settings.clone();
        blocking(move || {
            let mut size = crawls.size.lock().unwrap();
            let list: Vec<_> = crawls
                .entries
                .lock()
                .unwrap()
                .values()
                .map(|e| e.summary.clone())
                .collect();
            let bytes = serde_json::to_vec(&list)?.len();
            ensure!(
                list.len() <= 1024 && bytes <= MAX_METADATA,
                "crawl list is full"
            );
            let reservation = Reservation::new(&used, &settings, bytes as u64)?;
            disk::save(&settings.dir.join(FILE), &list)?;
            reservation.commit(bytes as u64);
            used.fetch_sub(*size, Ordering::Relaxed);
            *size = bytes as u64;
            Ok(())
        })
        .await?
    }

    pub(super) async fn start_following(&self, key: &str, crawl: &SavedCrawl) -> Result<()> {
        let summary = Summary {
            crawl: crawl.clone(),
            tally: Tally::default(),
            updated: crawl.began,
            ended: None,
            ready: 0,
        };
        self.crawls.entries.lock().unwrap().insert(
            key.into(),
            Entry {
                summary,
                waiting: None,
                streaming: true,
                captures: Captures::new(),
                ready_last_known: false,
                last_known: false,
            },
        );
        if let Err(error) = self.save_crawls().await {
            self.crawls.entries.lock().unwrap().remove(key);
            return Err(error);
        }
        Ok(())
    }

    async fn catch_up(&self, key: &str) {
        let (site, name) = key.split_once('/').unwrap();
        let state = self.first_dispatch(site, name).await;
        let mut captures = Captures::new();
        if let Some((state, _)) = &state {
            for (address, id) in &state.checkpoint.visited {
                if let Some(id) = id {
                    let Some(site) = address.parse().ok().as_ref().and_then(owc_fetcher::site)
                    else {
                        self.crawls
                            .entries
                            .lock()
                            .unwrap()
                            .get_mut(key)
                            .unwrap()
                            .last_known = true;
                        return;
                    };
                    captures
                        .entry(site)
                        .or_default()
                        .push((place_of_address(address), *id.as_bytes()));
                }
            }
        }
        let mut entries = self.crawls.entries.lock().unwrap();
        let entry = entries.get_mut(key).unwrap();
        entry.last_known = true;
        if let Some((state, waiting)) = state
            && state.crawl == entry.summary.crawl
        {
            let tally = state.checkpoint.tally();
            if state.end.is_none() && tally.captured < entry.summary.tally.captured {
                return;
            }
            if entry.captures != captures {
                entry.ready_last_known = tally.captured != 0;
            }
            entry.captures = captures;
            entry.waiting = waiting.filter(|_| state.end.is_none());
            entry.summary = Summary {
                ready: entry.summary.ready.min(tally.captured),
                crawl: state.crawl,
                updated: state.checkpoint.clock.max(entry.summary.crawl.began),
                ended: state.end.map(|note| note.ended),
                tally,
            };
            entry.last_known = false;
            self.crawls.changed.notify_one();
        }
    }

    async fn ready_to_query(&self, captures: Captures) -> Result<u64> {
        let mut total = 0;
        for (site, list) in captures {
            let count = self.segment_count_to_read(&site).await?;
            let mut parts = BTreeMap::<u32, Vec<_>>::new();
            for (place, id) in list {
                parts
                    .entry(segment_of_place(place, count))
                    .or_default()
                    .push(id);
            }
            for (number, ids) in parts {
                let key = segment_key(&site, number);
                let mut ready = None;
                for id in self.keep.indexers(&key) {
                    if let Ok(count) = self.index_progress(id, &key, &ids).await {
                        ready = Some(count);
                        break;
                    }
                }
                total += ready.context("no indexer answered")?;
            }
        }
        Ok(total)
    }

    pub(super) async fn follow_crawl(&self, key: &str) {
        let catch_up = {
            let entries = self.crawls.entries.lock().unwrap();
            let e = &entries[key];
            !e.streaming && (e.summary.ended.is_none() || e.captures.is_empty())
        };
        if catch_up {
            self.catch_up(key).await;
        }
        let captures = {
            let entries = self.crawls.entries.lock().unwrap();
            let e = &entries[key];
            if e.last_known || e.captures.is_empty() {
                return;
            }
            e.captures.clone()
        };
        let ready = self.ready_to_query(captures).await;
        let mut entries = self.crawls.entries.lock().unwrap();
        let entry = entries.get_mut(key).unwrap();
        entry.ready_last_known = ready.is_err();
        if let Ok(ready) = ready {
            if entry.summary.ready != ready {
                entry.summary.ready = ready;
                self.crawls.changed.notify_one();
            }
            if entry.summary.ended.is_some() && entry.summary.tally.captured == ready {
                entry.captures.clear();
            }
        }
    }

    pub(super) async fn follow_crawls(&self) {
        let save = async {
            loop {
                self.crawls.changed.notified().await;
                tokio::time::sleep(Duration::from_millis(250)).await;
                if let Err(error) = self.save_crawls().await {
                    tracing::warn!(%error,"could not save the crawl list");
                }
            }
        };
        let check = async {
            loop {
                let keys: Vec<_> = self
                    .crawls
                    .entries
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|(_, e)| {
                        e.summary.ended.is_none()
                            || e.summary.ready < e.summary.tally.captured
                            || e.ready_last_known
                    })
                    .map(|(key, _)| key.clone())
                    .collect();
                stream::iter(keys)
                    .for_each_concurrent(super::routes::FANOUT, |key| async move {
                        self.follow_crawl(&key).await;
                    })
                    .await;
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        };
        tokio::join!(save, check);
    }
}
