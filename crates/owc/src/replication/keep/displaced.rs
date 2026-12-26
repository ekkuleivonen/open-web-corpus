use super::*;
use crate::replication::{Ordering, Reply, Request, disk};
use owc_store::{ReadView, Segment, Store};

const ASK_AGAIN: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 30 });
const AFTER_SPLIT: Duration = Duration::from_secs(if cfg!(test) { 12 } else { 24 * 60 * 60 });
const FILE: &str = "displaced.json";

struct Tables {
    unsettled: Instant,
    spare: bool,
    dropped: bool,
}

pub(super) struct Displaced {
    view: watch::Receiver<View>,
    tables: BTreeMap<String, Tables>,
    archives: BTreeSet<String>,
}

impl Displaced {
    pub(super) fn new(view: &watch::Sender<View>) -> Mutex<Self> {
        let mut view = view.subscribe();
        view.mark_changed();
        Mutex::new(Self {
            view,
            tables: BTreeMap::new(),
            archives: BTreeSet::new(),
        })
    }

    fn keep(&mut self, site: String, dropped: bool) {
        self.tables.entry(site).or_insert(Tables {
            unsettled: Instant::now(),
            spare: false,
            dropped,
        });
    }

    fn save(&self, dir: &std::path::Path) -> Result<()> {
        let dropped = self.tables.iter().filter(|(_, tables)| tables.dropped);
        disk::save(
            &dir.join(FILE),
            &dropped.map(|(site, _)| site).collect::<Vec<_>>(),
        )
    }

    fn count(&self, s: &Store, site: &str) -> Option<Option<u32>> {
        let archive = self.archives.contains(site) && s.has_site(site) && !s.transient(site);
        let tables = self.tables.get(site);
        (archive || tables.is_some()).then(|| {
            tables.filter(|tables| !tables.dropped && !tables.spare)?;
            s.known_count(site)
                .filter(|_| s.indexed(site) && !s.damaged(site))
        })
    }
}

fn sealed_inputs(s: &Store, site: &str) -> Option<Vec<Hash>> {
    let files = s.known_inputs(site).ok()?;
    s.open_chunk(site)
        .is_none()
        .then(|| files.into_iter().map(|file| chunk(file).hash).collect())
}

fn count_of_tables(s: &Store, site: &str) -> u32 {
    s.known_count(site).unwrap_or(1)
}

impl Replication {
    fn displaced<T>(&self, read: impl FnOnce(&mut Displaced, &mut Store) -> T) -> Result<T> {
        let writer = self.archive_writer()?;
        let mut displaced = self.keep.displaced.lock().unwrap();
        let (changed, view) = {
            let view = displaced.view.borrow_and_update();
            (view.has_changed(), view.clone())
        };
        writer.with_store(|s| {
            if changed && view.has_holders() {
                let own = self.endpoint.id();
                let others = |ranks: Vec<_>| view.offers(own) && !ranks.contains(&own);
                let Displaced {
                    tables, archives, ..
                } = &mut *displaced;
                tables.retain(|site, tables| tables.dropped || others(view.indexes(site)));
                archives.clear();
                for Segment { site, .. } in s.segments() {
                    if others(holders(&view, &site)) {
                        displaced.archives.insert(site.clone());
                    }
                    if others(view.indexes(&site)) && s.indexed(&site) {
                        displaced.keep(site, false);
                    }
                }
            }
            Ok(read(&mut displaced, s))
        })
    }

    pub(in crate::replication) fn resume_displaced(&self) -> Result<()> {
        let mut displaced = self.keep.displaced.lock().unwrap();
        for site in disk::read::<Vec<String>>(&self.dir.join(FILE))? {
            displaced.keep(site, true);
        }
        Ok(())
    }

    pub(in crate::replication) fn has_displaced(&self) -> bool {
        self.displaced(|displaced, s| {
            let mut archives = displaced.archives.iter();
            !displaced.tables.is_empty() || archives.any(|site| displaced.count(s, site).is_some())
        })
        .unwrap_or(false)
    }

    pub(in crate::replication) fn moving(&self) -> bool {
        self.keep.copying()[1] || self.has_displaced()
    }

    pub(super) fn keeps_tables(&self, site: &str) -> bool {
        self.displaced(|displaced, _| displaced.tables.get(site).is_some_and(|t| !t.dropped))
            .unwrap_or(false)
    }

    pub(in crate::replication) fn for_others(
        &self,
        mut sites: Vec<String>,
    ) -> Result<Vec<(String, Option<u32>)>> {
        self.displaced(|displaced, s| {
            if sites.is_empty() {
                sites = displaced.tables.keys().cloned().collect();
            }
            let sites = sites.into_iter();
            sites
                .filter_map(|site| displaced.count(s, &site).map(|count| (site, count)))
                .collect()
        })
    }

    pub(in crate::replication) fn has_for_others(&self, sites: Vec<String>) -> Reply {
        let all = sites.is_empty();
        if all && matches!(self.can_answer(Vec::new()), Reply::Busy) {
            return Reply::Busy;
        }
        self.for_others(sites).map_or(Reply::Busy, |has| {
            Reply::Displaced(if all { self.moving() } else { !has.is_empty() }, has)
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
        let held = blocking(move || {
            sites.retain_mut(|(site, hashes)| {
                let known = writer.with_store(|s| {
                    let indexed = s.indexed(site) && !s.damaged(site);
                    (indexed && board.indexes(site).contains(&own))
                        .then(|| s.known_inputs(site).unwrap_or_default())
                });
                let known = known.into_iter().flatten().map(|file| file.hash);
                let known: BTreeSet<_> = known.collect();
                hashes.retain(|hash| known.contains(hash.as_bytes()));
                ReadView::open(&dir, Segment::from_key(site), None)
                    .is_ok_and(|(view, _)| view.ready > 0 && view.ready == view.committed)
            });
            sites
        });
        Ok(Reply::Staying(held.await?))
    }

    async fn make_room(&self, bytes: u64) -> Result<()> {
        while self.space().unwrap_or(0) < bytes {
            self.measure_index().await?;
            if self.space().unwrap_or(0) >= bytes {
                break;
            }
            let dropped = self.displaced(|displaced, _| {
                let kept = displaced.tables.iter().filter(|(_, t)| !t.dropped);
                let site = kept.min_by_key(|(_, t)| !t.spare)?.0.clone();
                displaced.tables.get_mut(&site)?.dropped = true;
                let saved = displaced.save(&self.dir);
                displaced.tables.get_mut(&site)?.dropped = saved.is_ok();
                Some(saved.map(|()| site))
            })?;
            let Some(site) = dropped else { break };
            self.keep.cleanup_index(self, site?).await?;
        }
        Ok(())
    }

    pub(in crate::replication) async fn hand_over(&self) -> Result<()> {
        let tables: Vec<_> = self.displaced(|displaced, _| {
            let tables = displaced.tables.iter();
            let read = |(site, t): (&String, &Tables)| {
                let waited = t.unsettled.elapsed() >= AFTER_SPLIT;
                (site.clone(), t.dropped, waited)
            };
            tables.map(read).collect()
        })?;
        let writer = self.archive_writer()?;
        let read = move |(site, dropped, waited): (String, bool, bool)| {
            writer.with_store(|s| {
                let hashes = if dropped {
                    Vec::new()
                } else {
                    sealed_inputs(s, &site)?
                };
                let count = waited.then(|| count_of_tables(s, &site));
                Some((site, hashes, count))
            })
        };
        let sites =
            blocking(move || tables.into_iter().filter_map(read).collect::<Vec<_>>()).await?;
        let view = self.keep.board();
        let mut asks = BTreeMap::<_, Vec<_>>::new();
        for (site, hashes, _) in &sites {
            for id in view.try_now(Job::Index, site, Purpose::Handover).0 {
                let asked = (site.clone(), hashes.clone());
                asks.entry(id).or_default().push(asked);
            }
        }
        let held: BTreeMap<_, _> = stream::iter(asks)
            .map(|(id, sites)| async move {
                let held = self.check_held(id, sites, Request::IndexedChunks).await;
                (id, held.unwrap_or_default())
            })
            .buffer_unordered(super::super::routes::CONTACTS)
            .collect()
            .await;
        for (site, hashes, count) in sites {
            let (ask, silent) = view.try_now(Job::Index, &site, Purpose::Handover);
            let spare = !ask.is_empty()
                && ask.iter().all(|id| {
                    let held = held[id].get(&site);
                    held.is_some_and(|held| hashes.iter().all(|hash| held.contains(hash)))
                });
            let settled = silent.is_empty() && !view.moving(&site);
            let split = match count {
                Some(old) if settled && !spare => {
                    let count = self.saved_segment_count(owc_ranking::root_site(&site));
                    count.await.is_ok_and(|count| count > Some(old))
                }
                _ => false,
            };
            self.displaced(|displaced, s| {
                let unchanged = self.keep.indexers(&site) == view.indexes(&site);
                let Some(tables) = displaced.tables.get_mut(&site).filter(|_| unchanged) else {
                    return Ok(());
                };
                tables.spare = spare;
                if !settled {
                    tables.unsettled = Instant::now();
                }
                let confirmed = spare
                    && silent.is_empty()
                    && (tables.dropped || sealed_inputs(s, &site) == Some(hashes));
                if !confirmed && !split {
                    return Ok(());
                }
                displaced.tables.remove(&site);
                self.keep.announcements.cleanup.push(&site);
                displaced.save(&self.dir)
            })??;
        }
        Ok(())
    }

    pub(super) async fn hand_over_tables(&self) {
        loop {
            tokio::time::sleep(ASK_AGAIN).await;
            let refused = self.keep.refused.swap(0, Ordering::Relaxed);
            let result = async {
                self.make_room(refused.max(1)).await?;
                self.hand_over().await
            };
            if let Err(error) = result.await {
                tracing::warn!(error = format!("{error:#}"), "cannot hand over tables yet");
            }
        }
    }
}
