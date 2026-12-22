use super::*;
use crate::replication::{Request, protocol::blocking, reports};
use owc_store::{ReadView, ReaderGuard, Segment, SegmentFiles};

#[derive(Debug, Default, Serialize, Deserialize, Clone)]
pub(in crate::replication) struct Progress {
    ready: u64,
    archived: u64,
}

impl Progress {
    pub(super) fn add_to(&self, status: &mut QueryStatus) -> Result<()> {
        let QueryStatus::Holders { captures, .. } = status else {
            anyhow::bail!("unexpected site coverage")
        };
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

impl Replication {
    pub(in crate::replication) async fn empty_segment(&self, key: &str) -> Reply {
        let Some((root, segment)) = owc_ranking::split_segment_key(key) else {
            return Reply::Refused;
        };
        if segment > 0
            && !self
                .segment_count(root)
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

    async fn confirmed_empty(&self, key: &str) -> bool {
        let holders = self.keep.archivers(key);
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

    pub(in crate::replication) fn can_answer(&self, mut sites: Vec<String>) -> Reply {
        let Ok(writer) = self.archive_writer() else {
            return Reply::Busy;
        };
        if self.sql.workers.available_permits() == 0
            || self.worker_limits().is_err()
            || writer.is_broken()
        {
            return Reply::Busy;
        }
        let own = self.endpoint.id();
        sites.retain(|site| {
            self.keep.indexers(site).contains(&own) && writer.with_store(|s| s.indexed(site))
        });
        Reply::Available(sites)
    }

    pub(super) async fn site_inputs(
        &self,
        work: Work,
        guard: &Arc<ReaderGuard>,
        deadline: Instant,
    ) -> Result<(Vec<SegmentFiles>, Progress)> {
        match work {
            Work::Sites { sites } => {
                ensure!(!sites.is_empty(), "empty SQL assignment");
                let own = self.endpoint.id();
                ensure!(
                    sites
                        .iter()
                        .all(|site| self.keep.indexers(site).contains(&own)),
                    "not a holder"
                );
                let expected = sites.len();
                let (segments, progress) = self
                    .read_sites(Some(sites), |_| true, guard, deadline)
                    .await?;
                ensure!(segments.len() == expected, "missing site files");
                Ok((segments, progress))
            }
            Work::All { peers } => {
                let own = self.endpoint.id();
                ensure!(
                    peers.len() <= reports::LIMIT && peers.contains_key(&own),
                    "invalid SQL peer list"
                );
                let board: Vec<_> = peers
                    .iter()
                    .map(|(id, &weight)| owc_ranking::Peer {
                        id: id.to_string(),
                        weight,
                    })
                    .collect();
                let view = self.keep.board_view();
                let local = own;
                let own = own.to_string();
                self.read_sites(
                    None,
                    move |site| {
                        view.borrow().indexes(site).contains(&local)
                            && owc_ranking::ranking(
                                &board,
                                &owc_ranking::Job::Index.key(site.as_bytes()),
                            )
                            .first()
                                == Some(&own)
                    },
                    guard,
                    deadline,
                )
                .await
            }
        }
    }

    async fn read_sites(
        &self,
        sites: Option<BTreeSet<String>>,
        include: impl Fn(&str) -> bool + Send + 'static,
        guard: &Arc<ReaderGuard>,
        deadline: Instant,
    ) -> Result<(Vec<SegmentFiles>, Progress)> {
        let guard = guard.clone();
        let dir = self.dir.clone();
        let writer = self.archive_writer()?;
        blocking(move || {
            ensure!(!writer.is_broken(), "store write failed");
            let sites = sites.unwrap_or_else(|| {
                writer
                    .with_store(|s| s.segments())
                    .into_iter()
                    .filter(|segment| *segment == Segment::from_key(&segment.site))
                    .map(|segment| segment.site)
                    .filter(|site| include(site))
                    .collect()
            });
            let mut progress = Progress::default();
            let mut segments = Vec::new();
            for site in sites {
                if !writer.with_store(|s| s.indexed(&site)) {
                    continue;
                }
                let (view, read) = ReadView::open(&dir, Segment::from_key(&site), Some(&guard))?;
                progress.ready += view.ready;
                progress.archived += view.committed;
                segments.push(read.ready_files(&guard, deadline.into_std())?);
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
        let (mut assigned, missing, expected) = match question.site_targets().await {
            Some(targets) if !targets.is_empty() => {
                ensure!(self.keep.has_holders(), "the board names no holder");
                let (assigned, missing) = self.named_sites(targets, report).await?;
                let expected = assigned.len() + missing.len();
                (assigned, missing, expected)
            }
            _ => {
                self.expire_reports();
                let mut peers = self.keep.peers_for_everything();
                ensure!(!peers.is_empty(), "the board names no holder");
                let expected = peers.len();
                peers.retain(|id, _| !report.unavailable.contains(id));
                let candidates = peers.keys().map(|&id| (id, vec![])).collect();
                let mut replies = self.sql_availability(candidates);
                while let Some((id, _, reply)) = replies.next().await {
                    if !matches!(reply, Reply::Available(..)) {
                        peers.remove(&id);
                    }
                }
                ensure!(!peers.is_empty(), "0 of {expected} peers answered");
                let peers = Arc::new(peers);
                let assigned = peers
                    .keys()
                    .map(|&id| {
                        (
                            id,
                            Work::All {
                                peers: peers.clone(),
                            },
                        )
                    })
                    .collect();
                (assigned, vec![], expected)
            }
        };
        let mut holders = BTreeMap::new();
        for (id, work) in &assigned {
            if let Work::Sites { sites } = work {
                holders.extend(sites.iter().map(|site| (site.clone(), id.to_string())));
            }
        }
        let mut status = QueryStatus::Holders {
            expected: expected as u64,
            answered: assigned.len() as u64,
            missing,
            captures: Default::default(),
            holders,
        };
        let guard = readers.enter();
        let mut segments = Vec::new();
        if let Some(local) = assigned.remove(&own) {
            let named = matches!(local, Work::Sites { .. });
            let inputs = self.site_inputs(local, &guard, deadline).await;
            let (files, progress) = if named { inputs.context(own)? } else { inputs? };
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
        targets: distributed::SiteTargets,
        report: &mut Report,
    ) -> Result<(BTreeMap<EndpointId, Work>, Vec<String>)> {
        let mut counts = futures::stream::iter(targets)
            .map(|(site, scope)| async move {
                self.segment_count(&site)
                    .await
                    .map(|count| (site, scope, count))
            })
            .buffer_unordered(CONTACTS);
        let mut remaining = BTreeMap::new();
        let mut split = BTreeSet::new();
        let mut bytes = 0;
        while let Some(result) = counts.next().await {
            let (site, scope, count) = result?;
            if count > 1 {
                split.insert(site.clone());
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
                remaining.insert(key.clone(), self.keep.indexers(&key).into_iter());
            }
        }
        let mut assigned = BTreeMap::<_, BTreeSet<_>>::new();
        let mut missing = Vec::new();
        while !remaining.is_empty() {
            let mut candidates = BTreeMap::<_, Vec<_>>::new();
            remaining.retain(|site, holders| {
                let declined = report.declined.get(site);
                if let Some(id) = holders.find(|id| {
                    !report.unavailable.contains(id)
                        && !declined.is_some_and(|ids| ids.contains(id))
                }) {
                    candidates.entry(id).or_default().push(site.clone());
                    true
                } else {
                    missing.push(site.clone());
                    false
                }
            });
            let mut replies = self.sql_availability(candidates);
            while let Some((id, names, reply)) = replies.next().await {
                let Reply::Available(available) = reply else {
                    if !assigned.contains_key(&id) {
                        report.unavailable.insert(id);
                    }
                    continue;
                };
                for site in available {
                    ensure!(
                        names.binary_search(&site).is_ok(),
                        "unassigned site in availability reply"
                    );
                    remaining.remove(&site);
                    assigned.entry(id).or_default().insert(site);
                }
                for site in names {
                    if remaining.contains_key(&site) {
                        report.declined.entry(site).or_default().insert(id);
                    }
                }
            }
        }
        let mut unknown = Vec::new();
        for key in missing {
            if !split.contains(owc_ranking::root_site(&key)) || !self.confirmed_empty(&key).await {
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
        ))
    }
}
