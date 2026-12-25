use super::{
    Replication, Reservation, disk,
    protocol::{MAX_METADATA, blocking},
};
use anyhow::{Result, ensure};
use futures::{StreamExt, stream};
use owc_crawl::{Report, frontier::Tally, work::CaptureReport};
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
}

struct Entry {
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
                    streaming: false,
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
        };
        self.crawls.entries.lock().unwrap().insert(
            key.into(),
            Entry {
                summary,
                streaming: true,
                last_known: false,
            },
        );
        if let Err(error) = self.save_crawls().await {
            self.crawls.entries.lock().unwrap().remove(key);
            return Err(error);
        }
        Ok(())
    }

    pub(super) async fn first_dispatch(
        &self,
        site: &str,
        name: &str,
    ) -> Option<super::dispatch::Crawl> {
        for id in self.keep.dispatchers(site) {
            if let Ok(Some(state)) = self.fetch_dispatch(id, site, name).await {
                return Some(state);
            }
        }
        None
    }

    async fn catch_up(&self, key: &str) {
        let (site, name) = key.split_once('/').unwrap();
        let state = self.first_dispatch(site, name).await;
        let mut entries = self.crawls.entries.lock().unwrap();
        let entry = entries.get_mut(key).unwrap();
        entry.last_known = true;
        if let Some(state) = state
            && state.crawl == entry.summary.crawl
        {
            let tally = state.checkpoint.tally();
            if state.end.is_none() && tally.captured < entry.summary.tally.captured {
                return;
            }
            entry.summary = Summary {
                crawl: state.crawl,
                updated: state.checkpoint.clock.max(entry.summary.crawl.began),
                ended: state.end.map(|note| note.ended),
                tally,
            };
            entry.last_known = false;
            self.crawls.changed.notify_one();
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
                    .filter(|(_, e)| !e.streaming && e.summary.ended.is_none())
                    .map(|(key, _)| key.clone())
                    .collect();
                stream::iter(keys)
                    .for_each_concurrent(super::routes::FANOUT, |key| async move {
                        self.catch_up(&key).await;
                    })
                    .await;
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        };
        tokio::join!(save, check);
    }
}
