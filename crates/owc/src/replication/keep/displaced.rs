use super::*;
use crate::replication::{Ordering, Reply, Request, disk};
use owc_store::{ReadView, Segment};
use std::ops::Bound;

const ASK_AGAIN: Duration = if cfg!(test) {
    Duration::from_secs(1)
} else {
    RETRY_OFFERS
};
const BATCH: usize = 256;

#[derive(Default)]
struct Tables {
    hashes: Vec<Hash>,
    ready: BTreeSet<EndpointId>,
    unsure: bool,
    dropped: bool,
}

pub(super) struct Displaced {
    view: watch::Receiver<View>,
    tables: BTreeMap<String, Tables>,
}

impl Displaced {
    pub(super) fn new(view: &watch::Sender<View>) -> Mutex<Self> {
        let mut view = view.subscribe();
        view.mark_changed();
        Mutex::new(Self {
            view,
            tables: BTreeMap::new(),
        })
    }
}

impl Replication {
    fn displaced<T>(&self, read: impl FnOnce(&mut BTreeMap<String, Tables>) -> T) -> Result<T> {
        let writer = self.archive_writer()?;
        let mut displaced = self.keep.displaced.lock().unwrap();
        if displaced.view.has_changed()? {
            let view = displaced.view.borrow_and_update().clone();
            let own = self.endpoint.id();
            let mut known = std::mem::take(&mut displaced.tables);
            let held = writer.with_store(|s| {
                let mut sites = s.segments();
                sites.retain(|segment| s.indexed(&segment.site));
                sites
            });
            let asked = view.question(&BTreeSet::new()).peers.contains_key(&own);
            let displaced_now = |site: &str| asked && !view.indexes(site).contains(&own);
            known.retain(|site, tables| {
                tables.ready.clear();
                displaced_now(site)
            });
            for Segment { site, .. } in held {
                if !known.contains_key(&site) && displaced_now(&site) {
                    let tables = Tables {
                        unsure: self.keep.interrupted() || self.still_copying(&writer, &site),
                        ..Default::default()
                    };
                    known.insert(site, tables);
                }
            }
            displaced.tables = known;
        }
        Ok(read(&mut displaced.tables))
    }

    pub(in crate::replication) fn keeps_tables(&self, site: &str) -> bool {
        self.displaced(|sites| sites.get(site).is_some_and(|tables| !tables.dropped))
            .unwrap_or(false)
    }

    pub(in crate::replication) fn unsure_of(&self, site: &str) -> bool {
        self.displaced(|sites| sites.get(site).is_some_and(|tables| tables.unsure))
            .unwrap_or(false)
    }

    pub(in crate::replication) fn displaced_tables(&self) -> Result<Reply> {
        let writer = self.archive_writer()?;
        let mut groups = BTreeMap::<BTreeSet<EndpointId>, Vec<String>>::new();
        let mut unsure = Vec::new();
        self.displaced(|sites| {
            writer.with_store(|s| {
                for (site, tables) in sites {
                    let mut ready = tables.ready.clone();
                    if !tables.dropped && s.indexed(site) && !s.damaged(site) {
                        if tables.unsure {
                            unsure.push(site.clone());
                        } else {
                            ready.insert(self.endpoint.id());
                        }
                    }
                    groups.entry(ready).or_default().push(site.clone());
                }
            })
        })?;
        let not_ready = self.keep.copying()[1];
        Ok(if groups.is_empty() && !not_ready {
            Reply::Available(Vec::new())
        } else {
            Reply::Indexer {
                not_ready,
                displaced: groups.into_iter().collect(),
                unsure,
            }
        })
    }

    pub(in crate::replication) async fn indexed_chunks(
        &self,
        mut sites: Vec<(String, Vec<Hash>)>,
    ) -> Result<Reply> {
        let own = self.endpoint.id();
        let board = self.keep.board();
        let dir = self.dir.clone();
        let writer = self.archive_writer()?;
        sites.retain(|(site, _)| !self.still_copying(&writer, site));
        let held = blocking(move || {
            sites.retain_mut(|(site, hashes)| {
                let inputs = writer.with_store(|s| {
                    (board.indexes(site).contains(&own) && s.indexed(site) && !s.damaged(site))
                        .then(|| s.known_inputs(site).ok())
                        .flatten()
                });
                let Some(inputs) = inputs else { return false };
                hashes.retain(|hash| inputs.iter().any(|file| file.hash == *hash.as_bytes()));
                ReadView::open(&dir, Segment::from_key(site), None)
                    .is_ok_and(|(view, _)| view.ready == view.committed)
            });
            sites
        })
        .await?;
        Ok(Reply::Staying(held))
    }

    async fn make_room(&self, bytes: u64) -> Result<()> {
        self.measure_index().await?;
        let mut left = bytes.saturating_sub(self.space().unwrap_or(0));
        let dir = self.dir.clone();
        self.displaced(|sites| {
            let mut kept: Vec<_> = sites.iter_mut().filter(|(_, t)| !t.dropped).collect();
            kept.sort_by_key(|(_, tables)| tables.ready.is_empty());
            for (site, tables) in kept {
                if left == 0 {
                    break;
                }
                let folder = dir.join("index/parsed").join(Segment::from_key(site).dir());
                left = left.saturating_sub(disk::folder_bytes(&dir, vec![folder]).unwrap_or(0));
                tables.dropped = true;
                self.keep.announcements.cleanup.push(site);
            }
        })
    }

    pub(in crate::replication) async fn ask_for_tables(&self, batch: Vec<String>) -> Result<()> {
        let writer = self.archive_writer()?;
        let held = blocking(move || {
            writer.with_store(|s| {
                batch
                    .into_iter()
                    .filter_map(|site| {
                        let files = s.known_inputs(&site).ok()?;
                        let count = s.compacted_count(&site).ok()?;
                        Some((site, files, count))
                    })
                    .collect::<Vec<_>>()
            })
        })
        .await?;
        let mut asks = BTreeMap::<EndpointId, Vec<_>>::new();
        for (site, files, count) in held {
            let bytes: u64 = files.iter().map(|file| file.end).sum();
            let split = (count > 1 || bytes * 2 >= self.policy.segment_archive_bytes.get())
                && self
                    .saved_segment_count(owc_ranking::root_site(&site))
                    .await
                    .is_ok_and(|saved| saved.is_some_and(|saved| saved > count));
            let current = self.keep.indexers(&site);
            self.displaced(|sites| {
                let Some(tables) = sites.get_mut(&site) else {
                    return;
                };
                if !tables.dropped {
                    tables.hashes = files.into_iter().map(|file| chunk(file).hash).collect();
                }
                if split {
                    tables.hashes.clear();
                    tables.dropped = true;
                    self.keep.announcements.cleanup.push(&site);
                }
                if !current.is_empty() && current.iter().all(|id| tables.ready.contains(id)) {
                    self.keep.announcements.cleanup.push(&site);
                    sites.remove(&site);
                    return;
                }
                for id in current {
                    if !tables.ready.contains(&id) {
                        let ask = (site.clone(), tables.hashes.clone());
                        asks.entry(id).or_default().push(ask);
                    }
                }
            })?;
        }
        stream::iter(asks)
            .for_each_concurrent(None, |(id, asked)| async move {
                let Ok(held) = self
                    .check_held(id, asked.clone(), Request::IndexedChunks)
                    .await
                else {
                    return;
                };
                let _ = self.displaced(|sites| {
                    for (site, hashes) in asked {
                        if held
                            .get(&site)
                            .is_some_and(|held| hashes.iter().all(|hash| held.contains(hash)))
                            && self.keep.indexers(&site).contains(&id)
                            && let Some(tables) = sites.get_mut(&site)
                        {
                            tables.ready.insert(id);
                        }
                    }
                });
            })
            .await;
        Ok(())
    }

    pub(super) async fn hand_over_tables(&self) {
        let mut last = String::new();
        loop {
            tokio::time::sleep(ASK_AGAIN).await;
            let mut refused = self.keep.refused.swap(0, Ordering::Relaxed);
            let result = async {
                let batch: Vec<_> = self.displaced(|sites| {
                    let rest = (Bound::Excluded(last.clone()), Bound::Unbounded);
                    let next = sites.range(rest).chain(sites.range(..=last.clone()));
                    next.take(BATCH).map(|(site, _)| site.clone()).collect()
                })?;
                let Some(site) = batch.last() else {
                    return Ok(());
                };
                if self.space() == Some(0) {
                    refused = refused.max(1);
                }
                if refused > 0 {
                    self.make_room(refused).await?;
                }
                last.clone_from(site);
                self.ask_for_tables(batch).await
            }
            .await;
            if let Err(error) = result {
                tracing::debug!(error = format!("{error:#}"), "cannot hand over tables yet");
            }
        }
    }
}
