use super::*;
use crate::replication::{
    Request,
    keep::{LISTED, View},
    protocol::blocking,
    reports,
};
use owc_ranking::{Job, Purpose};
use owc_store::{ReadView, ReaderGuard, Segment, SegmentFiles, WordCounts};
use tokio::sync::OwnedSemaphorePermit;

#[derive(Debug, Default, Serialize, Deserialize, Clone)]
pub(in crate::replication) struct Progress {
    ready: u64,
    archived: u64,
    #[serde(default)]
    damaged: Option<String>,
    #[serde(default)]
    handing_over: bool,
    #[serde(default)]
    different_indexers: bool,
}

impl Progress {
    pub(super) fn add_to(&self, status: &mut QueryStatus) -> Result<()> {
        let QueryStatus::Holders {
            captures,
            damaged,
            handing_over,
            expected,
            answered,
            different_indexers,
            ..
        } = status
        else {
            anyhow::bail!("unexpected site coverage")
        };
        *handing_over += u64::from(self.handing_over);
        *different_indexers |= self.different_indexers && answered == expected;
        if let Some(site) = &self.damaged {
            ensure!(
                owc_ranking::split_segment_key(site).is_some(),
                "invalid site"
            );
            damaged.get_or_insert_with(|| site.clone());
        }
        ensure!(self.ready <= self.archived, "invalid site coverage");
        captures.ready = captures
            .ready
            .checked_add(self.ready)
            .context("invalid ready count")?;
        captures.archived = captures
            .archived
            .checked_add(self.archived)
            .context("invalid archive count")?;
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
pub(in crate::replication) struct Count {
    work: Work,
    segment_counts: SegmentCounts,
    searches: Vec<String>,
}

#[derive(Serialize, Deserialize)]
pub(in crate::replication) struct Counted {
    words: Vec<WordCounts>,
    split: SegmentCounts,
}

fn ranked(peers: &BTreeMap<EndpointId, Indexer>) -> Vec<owc_ranking::Indexer> {
    peers
        .iter()
        .map(|(id, p)| owc_ranking::Indexer {
            id: id.to_string(),
            weight: p.weight,
            taking_part: p.taking_part,
            not_ready: p.not_ready,
        })
        .collect()
}

#[derive(Default)]
struct Copies {
    ready: BTreeMap<u64, BTreeSet<String>>,
    tables: BTreeMap<String, u32>,
}

fn choose_readers(
    indexers: &Indexers,
    copies: &BTreeMap<String, Copies>,
) -> (Displaced, Vec<String>) {
    let ranked = ranked(&indexers.peers);
    let mut readers = Displaced::new();
    let mut missing = Vec::new();
    for (site, copies) in copies {
        let reader = owc_ranking::first_with_tables(&ranked, site.as_bytes(), |id| {
            let sure = copies.ready.values().all(|ready| ready.contains(id));
            (sure || copies.tables.contains_key(id)).then_some(sure)
        });
        if !reader.is_some_and(|(_, sure)| sure) {
            missing.push(site.clone());
        }
        if let Some((id, _)) = reader {
            let count = copies.tables.get(id).copied().unwrap_or(0);
            let sites = readers.entry(id.parse().unwrap()).or_default();
            sites.insert(site.clone(), count);
        }
    }
    (readers, missing)
}

fn moved_from(site: &str, displaced: &Displaced) -> bool {
    let Some((root, segment)) = owc_ranking::split_segment_key(site) else {
        return false;
    };
    displaced.values().flatten().any(|(old, &count)| {
        count > 0
            && segment >= count
            && owc_ranking::split_segment_key(old) == Some((root, segment % count))
    })
}

fn at_least(mut counts: SegmentCounts, (site, count): (String, u32)) -> SegmentCounts {
    let known = counts.entry(site).or_insert(count);
    *known = count.max(*known);
    counts
}

fn segments_of_site(key: &str, segment_counts: &SegmentCounts) -> u32 {
    let site = owc_ranking::root_site(key);
    segment_counts.get(site).copied().unwrap_or(1)
}

impl Replication {
    pub(in crate::replication) async fn empty_segment(&self, key: &str) -> Reply {
        let Some((root, segment)) = owc_ranking::split_segment_key(key) else {
            return Reply::Refused;
        };
        if segment > 0
            && !self
                .segment_count_to_read(root)
                .await
                .is_ok_and(|count| segment < count)
        {
            return Reply::Refused;
        }
        if self.keep.archivers(key).contains(&self.endpoint.id())
            && self
                .archive_writer()
                .is_ok_and(|writer| !writer.is_broken() && !writer.with_store(|s| s.has_site(key)))
        {
            Reply::Missing
        } else {
            Reply::Refused
        }
    }

    async fn confirmed_empty(&self, key: &str, board: &View) -> bool {
        let (holders, unanswered) = board.try_now(Job::Archive, key, Purpose::Read);
        if !unanswered.is_empty() {
            return false;
        }
        for &id in &holders {
            let reply = if id == self.endpoint.id() {
                Ok(self.empty_segment(key).await)
            } else {
                self.ask(
                    self.address(id).await,
                    Request::EmptySegment(key.to_owned()),
                )
                .await
            };
            if !matches!(reply, Ok(Reply::Missing)) {
                return false;
            }
        }
        !holders.is_empty()
    }

    pub(in crate::replication) fn can_answer(&self, sites: Vec<String>) -> Reply {
        let Ok(writer) = self.archive_writer() else {
            return Reply::Busy;
        };
        if self.sql.workers.available_permits() == 0
            || self.worker_limits().is_err()
            || writer.is_broken()
        {
            return Reply::Busy;
        }
        if sites.is_empty() {
            return self.displaced_tables().unwrap_or(Reply::Busy);
        }
        let (mut ready, mut damaged, mut copying) = (Vec::new(), Vec::new(), Vec::new());
        for site in sites {
            let current = self.keep.indexers(&site).contains(&self.endpoint.id());
            let sure = if current {
                Some(!self.keep.still_copying(&site))
            } else {
                self.keeps_tables(&site)
            };
            let Some(sure) = sure.filter(|_| writer.with_store(|s| s.indexed(&site))) else {
                continue;
            };
            if writer.with_store(|s| s.damaged(&site)) {
                damaged.push(site);
            } else if !sure {
                copying.push(site);
            } else {
                ready.push(site);
            }
        }
        if damaged.is_empty() && copying.is_empty() {
            Reply::Available(ready)
        } else {
            Reply::Partial {
                ready,
                damaged,
                copying,
            }
        }
    }

    pub(super) async fn site_inputs(
        &self,
        work: Work,
        segment_counts: &SegmentCounts,
        searches: bool,
        guard: &Arc<ReaderGuard>,
    ) -> Result<(Vec<SegmentFiles>, Progress)> {
        let named = matches!(work, Work::Sites { .. });
        let retry = matches!(
            work,
            Work::All {
                retry_read: true,
                ..
            }
        );
        let view = self.keep.board();
        let handing_over = !named && view.leaving;
        let different_indexers = !handing_over
            && matches!(&work, Work::All { indexers, .. } if !view.same_indexers(indexers));
        let (sites, moved) = self.assigned_sites(work, segment_counts).await?;
        let expected = sites.len();
        let (mut segments, mut progress) = self
            .read_sites(sites, named, segment_counts.clone(), searches, guard)
            .await?;
        progress.handing_over = handing_over;
        progress.different_indexers = different_indexers || moved;
        ensure!(!named || segments.len() == expected, "missing site files");
        if retry || progress.damaged.is_some() {
            for of in segments
                .iter_mut()
                .flat_map(|segment| &mut segment.archives)
            {
                of.allow_missing_text = true;
            }
        }
        Ok((segments, progress))
    }

    pub(in crate::replication) async fn answer_word_counts(&self, count: Count) -> Result<Reply> {
        let (Some(readers), Ok(working)) =
            (self.readers(), self.sql.workers.clone().try_acquire_owned())
        else {
            return Ok(Reply::Busy);
        };
        let guard = readers.enter();
        let counted = self.count_words(count, &guard, Some(working)).await?;
        Ok(Reply::WordCounts(counted))
    }

    async fn count_words(
        &self,
        count: Count,
        guard: &Arc<ReaderGuard>,
        working: Option<OwnedSemaphorePermit>,
    ) -> Result<Counted> {
        let (sites, _) = self
            .assigned_sites(count.work, &count.segment_counts)
            .await?;
        let split = sites
            .iter()
            .filter_map(|key| owc_store::least_segments(key))
            .fold(SegmentCounts::new(), at_least);
        let segments: Vec<_> = sites
            .iter()
            .map(|key| {
                let count = segments_of_site(key, &count.segment_counts);
                (Segment::from_key(key), count)
            })
            .collect();
        let guard = guard.clone();
        let (asking, asked) = tokio::sync::oneshot::channel::<()>();
        let words = blocking(move || {
            let _working = working;
            owc_query::count_words(&count.searches, &segments, &guard, &|| !asking.is_closed())
        })
        .await??;
        drop(asked);
        Ok(Counted { words, split })
    }

    async fn add_word_counts(
        &self,
        question: distributed::Question,
        assigned: &BTreeMap<EndpointId, Work>,
        segment_counts: &mut SegmentCounts,
        guard: &Arc<ReaderGuard>,
        report: &mut Report,
    ) -> Result<distributed::Question> {
        let searches = question.searches();
        if searches.is_empty() {
            return Ok(question);
        }
        loop {
            let (totals, split) = self
                .ask_word_counts(&searches, assigned, segment_counts, guard, report)
                .await?;
            let unknown: Vec<_> = split
                .into_iter()
                .filter(|(site, _)| !segment_counts.contains_key(site))
                .collect();
            if unknown.is_empty() {
                return question
                    .with_word_counts(&searches, &totals)
                    .map_err(anyhow::Error::msg);
            }
            let mut counts = futures::stream::iter(unknown)
                .map(|(site, seen)| async move {
                    let saved = self.saved_segment_count(&site).await;
                    let count = saved.ok().flatten().unwrap_or(seen);
                    (site, count)
                })
                .buffer_unordered(CONTACTS);
            while let Some((site, count)) = counts.next().await {
                segment_counts.insert(site, count);
            }
        }
    }

    async fn ask_word_counts(
        &self,
        searches: &[String],
        assigned: &BTreeMap<EndpointId, Work>,
        segment_counts: &SegmentCounts,
        guard: &Arc<ReaderGuard>,
        report: &mut Report,
    ) -> Result<(Vec<WordCounts>, SegmentCounts)> {
        let own = self.endpoint.id();
        let requests: Vec<_> = assigned
            .iter()
            .map(|(&id, work)| {
                let count = Count {
                    work: work.clone(),
                    segment_counts: segment_counts.clone(),
                    searches: searches.to_vec(),
                };
                (id, count)
            })
            .collect();
        let budget = &report.budget;
        let mut replies = futures::stream::iter(requests)
            .map(|(id, count)| async move {
                if id == own {
                    return self.count_words(count, guard, None).await.context(id);
                }
                let request = Request::CountWords(Box::new(count));
                budget.charge(serde_json::to_vec(&request)?.len(), true)?;
                let mut left = MAX_METADATA;
                let reply = self
                    .ask_bounded(self.address(id).await, request, &mut left)
                    .await;
                budget.charge(MAX_METADATA - left, false)?;
                match reply {
                    Ok(Reply::WordCounts(counted)) => Ok(counted),
                    Ok(_) => Err(anyhow::anyhow!("unexpected word count reply").context(id)),
                    Err(error) => Err(error.context(id)),
                }
            })
            .buffer_unordered(CONTACTS);
        let mut totals = vec![WordCounts::default(); searches.len()];
        let mut split = SegmentCounts::new();
        let mut failures: Vec<anyhow::Error> = Vec::new();
        while let Some(reply) = replies.next().await {
            match reply {
                Ok(counted) => {
                    ensure!(
                        counted.words.len() == totals.len(),
                        "unexpected word count reply"
                    );
                    for (total, words) in totals.iter_mut().zip(&counted.words) {
                        total.add(words).context("invalid word counts")?;
                    }
                    split = counted.split.into_iter().fold(split, at_least);
                }
                Err(error) if error.is::<EndpointId>() => failures.push(error),
                Err(error) => return Err(error),
            }
        }
        drop(replies);
        if let Some(last) = failures.pop() {
            let others = failures.iter().filter_map(|error| error.downcast_ref());
            report.unavailable.extend(others);
            return Err(last);
        }
        Ok((totals, split))
    }

    async fn assigned_sites(
        &self,
        work: Work,
        segment_counts: &SegmentCounts,
    ) -> Result<(BTreeSet<String>, bool)> {
        let own = self.endpoint.id();
        let writer = self.archive_writer()?;
        match work {
            Work::Sites { sites } => {
                ensure!(!sites.is_empty(), "empty SQL assignment");
                for site in &sites {
                    ensure!(
                        self.keep.indexers(site).contains(&own)
                            || self.keeps_tables(site).is_some()
                                && writer.with_store(|s| s.compacted_count(site))?
                                    == segments_of_site(site, segment_counts),
                        "not a holder"
                    );
                }
                Ok((sites, false))
            }
            Work::All {
                indexers,
                displaced,
                ..
            } => {
                let peers = &indexers.peers;
                ensure!(
                    peers.len() <= reports::LIMIT && peers.get(&own).is_some_and(|p| p.taking_part),
                    "invalid SQL peer list"
                );
                blocking(move || {
                    let board = ranked(&indexers.peers);
                    let own_name = own.to_string();
                    let listed: BTreeSet<_> = displaced.values().flat_map(BTreeMap::keys).collect();
                    let mut sites = BTreeSet::new();
                    for (site, &count) in displaced.get(&own).into_iter().flatten() {
                        let held = writer.with_store(|s| {
                            s.indexed(site)
                                && (count == 0 || s.compacted_count(site).is_ok_and(|n| n == count))
                        });
                        ensure!(held, "displaced tables are gone");
                        sites.insert(site.clone());
                    }
                    let segments = writer.with_store(|s| s.segments()).into_iter();
                    let whole =
                        segments.filter(|segment| *segment == Segment::from_key(&segment.site));
                    sites.extend(whole.map(|segment| segment.site).filter(|site| {
                        !listed.contains(site)
                            && owc_ranking::answering_indexer(
                                &board,
                                indexers.copies,
                                site.as_bytes(),
                            ) == Some(&*own_name)
                    }));
                    let before = sites.len();
                    sites.retain(|site| !moved_from(site, &displaced));
                    let moved = sites.len() < before;
                    Ok((sites, moved))
                })
                .await?
            }
        }
    }

    async fn read_sites(
        &self,
        sites: BTreeSet<String>,
        named: bool,
        segment_counts: SegmentCounts,
        searches: bool,
        guard: &Arc<ReaderGuard>,
    ) -> Result<(Vec<SegmentFiles>, Progress)> {
        let guard = guard.clone();
        let dir = self.dir.clone();
        let writer = self.archive_writer()?;
        blocking(move || {
            ensure!(!writer.is_broken(), "store write failed");
            let mut progress = Progress::default();
            let mut segments = Vec::new();
            for site in sites {
                if named && !writer.with_store(|s| s.indexed(&site)) {
                    continue;
                }
                let segment = Segment::from_key(&site);
                let searched = searches
                    .then(|| guard.text_processed(&segment))
                    .transpose()
                    .map_err(anyhow::Error::msg)?;
                let damage = writer.with_store(|s| s.damaged(&site));
                if damage {
                    progress.damaged.get_or_insert_with(|| site.clone());
                }
                let opened =
                    ReadView::open(&dir, segment, Some(&guard)).and_then(|(view, read)| {
                        let files = read.ready_files(&guard)?;
                        Ok((view, files))
                    });
                let (view, mut files) = match opened {
                    Ok(ready) => ready,
                    Err(_) if !named && damage => continue,
                    Err(error) => return Err(error.into()),
                };
                progress.ready += searched.map_or(view.ready, |ready| ready.min(view.ready));
                progress.archived += view.committed;
                files.segments_of_site = segments_of_site(&site, &segment_counts);
                segments.push(files);
            }
            Ok((segments, progress))
        })
        .await?
    }

    pub(super) async fn ask_sites(
        &self,
        sql: &str,
        readers: &Arc<Readers>,
        limits: QueryLimits,
        deadline: Instant,
        report: &mut Report,
    ) -> Result<(Answer, Vec<Remote>, QueryStatus)> {
        let views = self.active_views();
        let question = distributed::question_with_views(sql, limits, &views)
            .await
            .map_err(anyhow::Error::msg)?;
        if !question.reads_collection {
            let answer = owc_query::ask_snapshot_with_views(
                vec![],
                sql,
                limits,
                deadline,
                readers.enter(),
                &views,
            )
            .await
            .map_err(anyhow::Error::msg)?;
            return Ok((answer, vec![], QueryStatus::Local));
        }
        let own = self.endpoint.id();
        self.expire_reports();
        let board = self.keep.board();
        let mut segment_counts = SegmentCounts::new();
        let (mut assigned, missing, expected, unconfirmed_segments) =
            match question.site_targets().await {
                Some(targets) if !targets.is_empty() => {
                    ensure!(board.has_holders(), "the board names no holder");
                    let (assigned, missing, unconfirmed) = self
                        .named_sites(&board, targets, &mut segment_counts, report)
                        .await?;
                    let expected = assigned.len() + missing.len();
                    (assigned, missing, expected, unconfirmed)
                }
                _ => {
                    let (mut peers, expected) = board.peers_for_everything();
                    ensure!(!peers.is_empty(), "the board names no holder");
                    peers.retain(|id| !report.unavailable.contains(id));
                    let candidates = peers.iter().map(|&id| (id, vec![])).collect();
                    let mut replies = self.sql_availability(candidates);
                    let mut displaced = BTreeMap::<_, Copies>::new();
                    let mut copying = BTreeSet::new();
                    let (mut unlisted, mut bytes) = (false, 0);
                    while let Some((id, _, reply)) = replies.next().await {
                        match reply {
                            Reply::Available(..) => {}
                            Reply::Indexer {
                                not_ready,
                                displaced: groups,
                                more,
                            } => {
                                if not_ready {
                                    copying.insert(id);
                                }
                                unlisted |= more;
                                for (ready, sites) in groups {
                                    let ready = ready.iter().map(EndpointId::to_string);
                                    let ready: Vec<_> = ready.collect();
                                    for (site, chunks, tables) in sites {
                                        bytes += site.len() + 40;
                                        if bytes > LISTED {
                                            unlisted = true;
                                            break;
                                        }
                                        let copies = displaced.entry(site).or_default();
                                        let known = copies.ready.entry(chunks).or_default();
                                        known.extend(ready.iter().cloned());
                                        if let Some((count, sure)) = tables {
                                            copies.tables.insert(id.to_string(), count);
                                            if sure {
                                                known.insert(id.to_string());
                                            }
                                        }
                                    }
                                }
                            }
                            _ => {
                                peers.remove(&id);
                            }
                        }
                    }
                    ensure!(!peers.is_empty(), "0 of {expected} peers answered");
                    let mut indexers = board.question(&peers);
                    for id in &peers {
                        indexers.peers.get_mut(id).unwrap().not_ready = copying.contains(id);
                    }
                    let indexers = Arc::new(indexers);
                    let view = indexers.clone();
                    let (displaced, missing) =
                        blocking(move || choose_readers(&view, &displaced)).await?;
                    let work = Work::All {
                        indexers,
                        retry_read: report.retry_read,
                        displaced: Arc::new(displaced),
                    };
                    let assigned = peers.into_iter().map(|id| (id, work.clone())).collect();
                    (assigned, missing, expected, unlisted)
                }
            };
        let question = self
            .add_word_counts(
                question,
                &assigned,
                &mut segment_counts,
                &readers.enter(),
                report,
            )
            .await?;
        let searches = !question.searches().is_empty();
        let mut holders = BTreeMap::new();
        for (id, work) in &assigned {
            if let Work::Sites { sites } = work {
                holders.extend(sites.iter().map(|site| (site.clone(), id.to_string())));
            }
        }
        let mut status = QueryStatus::Holders {
            expected: expected as u64,
            handing_over: board.handing_over,
            unconfirmed_segments,
            different_indexers: false,
            damaged: None,
            answered: assigned.len() as u64,
            missing,
            captures: Default::default(),
            holders,
        };
        let guard = readers.enter();
        let mut segments = Vec::new();
        if let Some(local) = assigned.remove(&own) {
            let inputs = self
                .site_inputs(local, &segment_counts, searches, &guard)
                .await;
            let (files, progress) = inputs.context(own)?;
            progress.add_to(&mut status)?;
            segments = files;
        }
        if assigned.is_empty() {
            let answer =
                owc_query::ask_snapshot_with_views(segments, sql, limits, deadline, guard, &views)
                    .await
                    .map_err(anyhow::Error::msg)?;
            return Ok((answer, vec![], status));
        }
        ensure!(
            assigned.len() <= reports::LIMIT,
            "SQL worker limit exceeded"
        );
        let mut work = BTreeMap::new();
        for (id, assignment) in assigned {
            work.insert(id, (self.address(id).await, assignment));
        }
        let plan = question.distribute().map_err(anyhow::Error::msg)?;
        self.execute_tasks(
            Tasks {
                plan,
                segments,
                guard,
                work,
                segment_counts,
                status,
            },
            limits,
            deadline,
            report,
        )
        .await
    }

    fn sql_availability(
        &self,
        candidates: BTreeMap<EndpointId, Vec<String>>,
    ) -> impl futures::Stream<Item = (EndpointId, Vec<String>, Reply)> + Unpin {
        let own = self.endpoint.id();
        futures::stream::iter(candidates)
            .map(move |(id, names)| async move {
                let reply = if id == own {
                    self.can_answer(names.clone())
                } else {
                    self.ask(self.address(id).await, Request::CanAnswer(names.clone()))
                        .await
                        .unwrap_or(Reply::Refused)
                };
                (id, names, reply)
            })
            .buffer_unordered(CONTACTS)
    }

    async fn named_sites(
        &self,
        board: &View,
        targets: distributed::SiteTargets,
        segment_counts: &mut SegmentCounts,
        report: &mut Report,
    ) -> Result<(BTreeMap<EndpointId, Work>, Vec<String>, bool)> {
        let mut counts = futures::stream::iter(targets)
            .map(|(site, scope)| async move {
                self.read_segments(&site, board)
                    .await
                    .map(|(record, confirmed)| (site, scope, record.count, confirmed))
            })
            .buffer_unordered(CONTACTS);
        let mut unconfirmed = false;
        let mut remaining = BTreeMap::new();
        let mut bytes = 0;
        while let Some(result) = counts.next().await {
            let (site, scope, count, confirmed) = result?;
            unconfirmed |= !confirmed;
            if count > 1 {
                segment_counts.insert(site.clone(), count);
            }
            let segments: Vec<u32> = match scope {
                distributed::SiteScope::Urls(urls) if !urls.is_empty() => urls
                    .iter()
                    .map(|url| owc_ranking::segment_of_address(url, count))
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect(),
                _ => (0..count).collect(),
            };
            for p in segments {
                let key = owc_ranking::segment_key(&site, p);
                bytes += key.len() + 3;
                ensure!(bytes <= MAX_METADATA, "SQL request limit exceeded");
                remaining.insert(
                    key.clone(),
                    (board.read_indexers(key.as_bytes()).into_iter(), None),
                );
            }
        }
        let mut assigned = BTreeMap::<_, BTreeSet<_>>::new();
        let mut missing = Vec::new();
        while !remaining.is_empty() {
            let mut candidates = BTreeMap::<_, Vec<_>>::new();
            remaining.retain(|site, (holders, partial)| {
                let declined = report.declined.get(site);
                if let Some(id) = holders.find(|id| {
                    !report.unavailable.contains(id)
                        && !declined.is_some_and(|ids| ids.contains(id))
                }) {
                    candidates.entry(id).or_default().push(site.clone());
                    true
                } else {
                    let partial = partial.filter(|(id, _)| !report.unavailable.contains(id));
                    if let Some((id, copying)) = partial {
                        unconfirmed |= copying && board.has_displaced();
                        assigned.entry(id).or_default().insert(site.clone());
                    } else {
                        missing.push(site.clone());
                    }
                    false
                }
            });
            let mut replies = self.sql_availability(candidates);
            while let Some((id, names, reply)) = replies.next().await {
                let (available, partial) = match reply {
                    Reply::Available(sites) => (sites, [vec![], vec![]]),
                    Reply::Partial {
                        ready,
                        damaged,
                        copying,
                    } => (ready, [damaged, copying]),
                    _ => {
                        if !assigned.contains_key(&id) {
                            report.unavailable.insert(id);
                        }
                        continue;
                    }
                };
                for (site, copying) in partial
                    .iter()
                    .zip([false, true])
                    .flat_map(|(sites, copying)| sites.iter().map(move |site| (site, copying)))
                {
                    ensure!(names.binary_search(site).is_ok(), "unassigned partial site");
                    if let Some((_, partial)) = remaining.get_mut(site) {
                        partial.get_or_insert((id, copying));
                    }
                }
                for site in available {
                    ensure!(
                        names.binary_search(&site).is_ok(),
                        "unassigned site in availability reply"
                    );
                    remaining.remove(&site);
                    assigned.entry(id).or_default().insert(site);
                }
                for site in names {
                    if remaining.contains_key(&site)
                        && !partial.iter().flatten().any(|s| *s == site)
                    {
                        report.declined.entry(site).or_default().insert(id);
                    }
                }
            }
        }
        let mut unknown = Vec::new();
        for key in missing {
            if !segment_counts.contains_key(owc_ranking::root_site(&key))
                || board.has_displaced()
                || !self.confirmed_empty(&key, board).await
            {
                unknown.push(key);
            }
        }
        let missing = unknown;
        ensure!(
            !assigned.is_empty() || missing.is_empty(),
            "0 of {} peers answered; no holder could be read for {}",
            missing.len(),
            missing.join(", ")
        );
        Ok((
            assigned
                .into_iter()
                .map(|(id, sites)| (id, Work::Sites { sites }))
                .collect(),
            missing,
            unconfirmed,
        ))
    }
}

#[test]
fn copies_with_other_chunks_need_a_confirmation_for_each() {
    let ids = [1, 2, 3].map(|n| iroh::SecretKey::from_bytes(&[n; 32]).public());
    let peers = ids.map(|id| {
        let indexer = Indexer {
            weight: (0, 1),
            taking_part: true,
            not_ready: false,
        };
        (id, indexer)
    });
    let indexers = Indexers {
        copies: 1,
        peers: peers.into(),
    };
    let [current, first, second] = ids.map(|id| id.to_string());
    let choose = |ready| {
        let copies = Copies {
            ready,
            tables: [(first.clone(), 1), (second.clone(), 1)].into(),
        };
        choose_readers(&indexers, &[("example.com".to_owned(), copies)].into())
    };
    let one = [current.clone(), first.clone()].into();
    let two = [second.clone()].into();
    let (_, missing) = choose([(1, one), (2, two)].into());
    assert_eq!(missing, ["example.com"]);
    let one = [current.clone(), first.clone()].into();
    let two = [current.clone(), second.clone()].into();
    let (readers, missing) = choose([(1, one), (2, two)].into());
    assert!(missing.is_empty());
    assert_eq!(
        readers,
        [(ids[0], [("example.com".to_owned(), 0)].into())].into()
    );
}
