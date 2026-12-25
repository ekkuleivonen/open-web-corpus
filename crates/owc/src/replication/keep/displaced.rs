use super::*;
use crate::replication::{Ordering, Reply, Request, disk, protocol::MAX_METADATA};
use owc_store::{ReadView, Segment};
use serde::{Deserialize, Serialize};
use std::{ops::Bound, path::Path};

const ASK_AGAIN: Duration = if cfg!(test) {
    Duration::from_secs(1)
} else {
    RETRY_OFFERS
};
const BATCH: usize = 256;
const FILE: &str = "displaced.json";
pub(in crate::replication) const LISTED: usize = MAX_METADATA / 2;
pub(in crate::replication) type Listed = (String, u64, Option<(u32, bool)>, BTreeSet<EndpointId>);

#[derive(Default, Clone, Serialize, Deserialize)]
struct Tables {
    count: u32,
    chunks: Vec<ArchiveChunk>,
    unsure: bool,
    dropped: bool,
    #[serde(skip)]
    ready: BTreeMap<EndpointId, Hash>,
}

impl Tables {
    fn inventory(&self) -> Hash {
        inventory(&self.chunks)
    }

    fn ready(&self) -> BTreeSet<EndpointId> {
        let chunks = self.inventory();
        let ready = self.ready.iter().filter(|(_, hash)| **hash == chunks);
        ready.map(|(&id, _)| id).collect()
    }
}

type Sites = BTreeMap<String, Tables>;

pub(super) struct Displaced {
    view: watch::Receiver<View>,
    sites: Sites,
}

impl Displaced {
    pub(super) fn new(view: &watch::Sender<View>) -> Mutex<Self> {
        let mut view = view.subscribe();
        view.mark_changed();
        Mutex::new(Self {
            view,
            sites: BTreeMap::new(),
        })
    }

    fn save(&mut self, dir: &Path) {
        let sites = self.sites.iter();
        let kept: BTreeMap<_, _> = sites.filter(|(_, t)| t.unsure || t.dropped).collect();
        if let Err(error) = disk::save(&dir.join(FILE), &kept) {
            tracing::warn!(%error, "cannot save which displaced tables are missing");
        }
    }
}

impl Keep {
    pub(super) fn resume_displaced(&self, dir: &Path) {
        let decode = |bytes: &[u8]| Ok(serde_json::from_slice(bytes)?);
        let (sites, _) = disk::read_list(&dir.join(FILE), decode).unwrap_or_else(|error| {
            tracing::warn!(%error, "cannot read which displaced tables are missing");
            Default::default()
        });
        let mut displaced = self.displaced.lock().unwrap();
        displaced.sites = sites;
    }
}

pub(in crate::replication) fn tables_built(dir: &Path, site: &str) -> bool {
    ReadView::open(dir, Segment::from_key(site), None)
        .is_ok_and(|(view, _)| view.ready == view.committed)
}

fn read_chunks(s: &owc_store::Store, site: &str) -> io::Result<(u32, Vec<ArchiveChunk>)> {
    Ok((s.compacted_count(site)?, s.known_inputs(site)?))
}

impl Replication {
    fn displaced<T>(&self, read: impl FnOnce(&mut Sites) -> T) -> Result<T> {
        let writer = self.archive_writer()?;
        let mut displaced = self.keep.displaced.lock().unwrap();
        if displaced.view.has_changed()? {
            let view = displaced.view.borrow_and_update().clone();
            let peers = view.question(&BTreeSet::new()).peers;
            let own = self.endpoint.id();
            if !peers.is_empty() {
                self.check_copies(&writer);
                displaced.sites.retain(|site, tables| {
                    let current = view.indexes(site);
                    tables.ready.retain(|id, _| current.contains(id));
                    tables.dropped || peers.contains_key(&own) && !current.contains(&own)
                });
                for Segment { site, .. } in writer.with_store(|s| s.segments()) {
                    if peers.contains_key(&own)
                        && !displaced.sites.contains_key(&site)
                        && !view.indexes(&site).contains(&own)
                        && writer.with_store(|s| s.indexed(&site))
                    {
                        let read = writer.with_store(|s| read_chunks(s, &site));
                        let unsure = self.keep.received(&site) || read.is_err();
                        let (count, chunks) = read.unwrap_or_default();
                        let tables = Tables {
                            count,
                            chunks,
                            unsure,
                            ..Default::default()
                        };
                        displaced.sites.insert(site, tables);
                    }
                }
                displaced.save(&self.dir);
            }
        }
        Ok(read(&mut displaced.sites))
    }

    pub(in crate::replication) fn has_displaced(&self) -> bool {
        self.displaced(|sites| !sites.is_empty()).unwrap_or(false)
    }

    pub(in crate::replication) fn keeps_tables(&self, site: &str) -> Option<bool> {
        self.displaced(|sites| {
            let tables = sites.get(site).filter(|tables| !tables.dropped)?;
            Some(!tables.unsure)
        })
        .ok()?
    }

    pub(super) fn refresh_displaced(&self, site: &str) {
        let writer = self.archive_writer();
        let _ = self.displaced(|sites| {
            if let Some(tables) = sites.get_mut(site).filter(|tables| !tables.dropped)
                && let Ok(read) = writer.and_then(|w| Ok(w.with_store(|s| read_chunks(s, site))?))
            {
                (tables.count, tables.chunks) = read;
            }
        });
    }

    pub(in crate::replication) fn displaced_tables(&self) -> Result<Reply> {
        let writer = self.archive_writer()?;
        let mut displaced = Vec::<Listed>::new();
        let mut bytes = 0;
        let mut more = false;
        self.displaced(|sites| {
            for (site, tables) in sites {
                let held =
                    !tables.dropped && writer.with_store(|s| s.indexed(site) && !s.damaged(site));
                let chunks = tables.inventory().as_bytes()[..8].try_into().unwrap();
                let ready = if tables.unsure {
                    BTreeSet::new()
                } else {
                    tables.ready()
                };
                bytes += site.len() + 40 + 70 * ready.len();
                more = bytes > LISTED;
                if more {
                    break;
                }
                displaced.push((
                    site.clone(),
                    u64::from_le_bytes(chunks),
                    held.then_some((tables.count, !tables.unsure)),
                    ready,
                ));
            }
        })?;
        let not_ready = self.keep.copying()[1];
        Ok(if displaced.is_empty() && !not_ready {
            Reply::Available(Vec::new())
        } else {
            Reply::Indexer {
                not_ready,
                displaced,
                more,
            }
        })
    }

    pub(in crate::replication) async fn has_tables(
        &self,
        mut sites: Vec<(String, u32, Vec<Hash>)>,
    ) -> Result<Reply> {
        let own = self.endpoint.id();
        let board = self.keep.board();
        let dir = self.dir.clone();
        let writer = self.archive_writer()?;
        let ready = blocking(move || {
            sites.retain(|(site, count, hashes)| {
                board.indexes(site).contains(&own)
                    && writer.with_store(|s| {
                        s.indexed(site)
                            && !s.damaged(site)
                            && read_chunks(s, site).is_ok_and(|(current, chunks)| {
                                let known: BTreeSet<_> = chunks.iter().map(|f| f.hash).collect();
                                current > *count
                                    || hashes.iter().all(|hash| known.contains(hash.as_bytes()))
                            })
                    })
                    && tables_built(&dir, site)
            });
            sites.into_iter().map(|(site, ..)| site).collect()
        })
        .await?;
        Ok(Reply::Available(ready))
    }

    async fn make_room(&self, bytes: u64) -> Result<()> {
        while self.space().unwrap_or(0) < bytes {
            self.measure_index().await?;
            if self.space().unwrap_or(0) >= bytes {
                break;
            }
            let dropped = self.displaced(|sites| {
                let kept = sites.iter_mut().filter(|(_, tables)| !tables.dropped);
                let (site, tables) = kept.min_by_key(|(_, t)| t.ready().is_empty())?;
                tables.dropped = true;
                Some(site.clone())
            })?;
            let Some(site) = dropped else { break };
            self.keep.displaced.lock().unwrap().save(&self.dir);
            self.keep.cleanup_index(self, site).await?;
        }
        Ok(())
    }

    pub(in crate::replication) async fn ask_for_tables(&self, batch: Vec<String>) -> Result<()> {
        let mut asks = BTreeMap::<EndpointId, (usize, Vec<_>, Vec<_>)>::new();
        let mut done = false;
        for site in batch {
            self.refresh_displaced(&site);
            let current = self.keep.indexers(&site);
            let (ask, _) = self.keep.try_now(Job::Index, &site, Purpose::Handover);
            self.displaced(|sites| {
                let Some(tables) = sites.get(&site) else {
                    return;
                };
                let ready = tables.ready();
                if !current.is_empty() && current.iter().all(|id| ready.contains(id)) {
                    sites.remove(&site);
                    self.keep.announcements.cleanup.push(&site);
                    done = true;
                    return;
                }
                let hashes: Vec<_> = tables.chunks.iter().map(|f| chunk(*f).hash).collect();
                let size = site.len() + 80 * hashes.len() + 40;
                for id in ask {
                    let (bytes, asked, chunks) = asks.entry(id).or_default();
                    if !ready.contains(&id)
                        && (tables.dropped || !hashes.is_empty())
                        && *bytes + size <= LISTED
                    {
                        *bytes += size;
                        asked.push((site.clone(), tables.count, hashes.clone()));
                        chunks.push((site.clone(), tables.inventory()));
                    }
                }
            })?;
        }
        if done {
            self.keep.displaced.lock().unwrap().save(&self.dir);
        }
        stream::iter(asks)
            .for_each_concurrent(None, |(id, (_, asked, chunks))| async move {
                let reply = if id == self.endpoint.id() {
                    self.has_tables(asked).await
                } else {
                    let request = Request::HasTables(asked);
                    self.ask(self.address(id).await, request).await
                };
                if let Ok(Reply::Available(ready)) = reply {
                    let _ = self.displaced(|sites| {
                        for (site, chunks) in chunks {
                            if ready.contains(&site)
                                && let Some(tables) = sites.get_mut(&site)
                            {
                                tables.ready.insert(id, chunks);
                            }
                        }
                    });
                }
            })
            .await;
        Ok(())
    }

    pub(super) async fn hand_over_tables(&self) {
        let mut last = String::new();
        loop {
            tokio::time::sleep(ASK_AGAIN).await;
            let result = async {
                let refused = self.keep.refused.swap(0, Ordering::Relaxed);
                let batch: Vec<_> = self.displaced(|sites| {
                    let rest = (Bound::Excluded(last.clone()), Bound::Unbounded);
                    let next = sites.range(rest).chain(sites.range(..=last.clone()));
                    next.take(BATCH).map(|(site, _)| site.clone()).collect()
                })?;
                let Some(site) = batch.last() else {
                    return Ok(());
                };
                last.clone_from(site);
                self.make_room(refused.max(1)).await?;
                self.ask_for_tables(batch).await
            }
            .await;
            if let Err(error) = result {
                tracing::debug!(error = format!("{error:#}"), "cannot hand over tables yet");
            }
        }
    }
}

#[test]
fn a_confirmation_counts_only_for_the_chunks_it_was_given_for() {
    let file = |n| ArchiveChunk {
        id: n,
        end: 1,
        hash: [n as u8; 32],
    };
    let id = iroh::SecretKey::generate().public();
    let mut tables = Tables {
        chunks: vec![file(1)],
        ..Default::default()
    };
    tables.ready.insert(id, tables.inventory());
    assert_eq!(tables.ready(), [id].into());
    tables.chunks.push(file(2));
    assert!(tables.ready().is_empty());
}
