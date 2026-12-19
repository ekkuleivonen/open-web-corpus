use super::*;
use crate::replication::{Request, protocol::blocking, reports};
use owc_store::{Part, PartFiles, ReadView, ReaderGuard};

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
    pub(in crate::replication) fn can_answer(&self, mut sites: Vec<String>) -> Reply {
        let Ok(writer) = self.archive_writer() else {
            return Reply::Busy;
        };
        if self.sql.workers.available_permits() == 0 || self.worker_limits().is_err() {
            return Reply::Busy;
        }
        let own = self.endpoint.id();
        sites.retain(|site| {
            self.keep.holders(site).contains(&own) && writer.with_store(|s| s.has_site(site))
        });
        Reply::Available(sites)
    }

    pub(super) async fn site_inputs(
        &self,
        work: Work,
        guard: &Arc<ReaderGuard>,
        deadline: Instant,
    ) -> Result<(Vec<PartFiles>, Progress)> {
        match work {
            Work::Sites { sites } => {
                ensure!(!sites.is_empty(), "empty SQL assignment");
                let own = self.endpoint.id();
                ensure!(
                    sites
                        .iter()
                        .all(|site| self.keep.holders(site).contains(&own)),
                    "not a holder"
                );
                let expected = sites.len();
                let (parts, progress) = self
                    .read_sites(Some(sites), |_| true, guard, deadline)
                    .await?;
                ensure!(parts.len() == expected, "missing site files");
                Ok((parts, progress))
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
                let own = own.to_string();
                self.read_sites(
                    None,
                    move |site| owc_ranking::ranking(&board, site.as_bytes()).first() == Some(&own),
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
    ) -> Result<(Vec<PartFiles>, Progress)> {
        let guard = guard.clone();
        let dir = self.dir.clone();
        let writer = self.archive_writer()?;
        blocking(move || {
            let sites = sites.unwrap_or_else(|| {
                writer
                    .with_store(|s| s.parts())
                    .into_iter()
                    .filter(|part| *part == Part::whole_site(&part.site))
                    .map(|part| part.site)
                    .filter(|site| include(site))
                    .collect()
            });
            let mut progress = Progress::default();
            let mut parts = Vec::new();
            for site in sites {
                if !writer.with_store(|s| s.has_site(&site)) {
                    continue;
                }
                let (view, read) = ReadView::open(&dir, Part::whole_site(&site), Some(&guard))?;
                progress.ready += view.ready;
                progress.archived += view.committed;
                parts.push(read.ready_files(&guard, deadline.into_std())?);
            }
            Ok((parts, progress))
        })
        .await?
    }

    async fn read_own(
        &self,
        sites: Option<BTreeSet<String>>,
        sql: &str,
        readers: &Arc<Readers>,
        limits: QueryLimits,
        deadline: Instant,
    ) -> Result<(Answer, Vec<Remote>, QueryStatus)> {
        let guard = readers.enter();
        let (parts, progress) = self.read_sites(sites, |_| true, &guard, deadline).await?;
        let answer = owc_query::ask_snapshot(parts, sql, limits, deadline, guard)
            .await
            .map_err(anyhow::Error::msg)?;
        let status = QueryStatus::Own(owc_control::CaptureCoverage {
            ready: progress.ready,
            archived: progress.archived,
        });
        Ok((answer, vec![], status))
    }

    pub(super) async fn ask_sites(
        &self,
        sql: &str,
        readers: &Arc<Readers>,
        limits: QueryLimits,
        deadline: Instant,
        report: &mut Report,
    ) -> Result<(Answer, Vec<Remote>, QueryStatus)> {
        let question = distributed::question(sql, limits)
            .await
            .map_err(anyhow::Error::msg)?;
        if !question.reads_collection {
            let answer = owc_query::ask_snapshot(vec![], sql, limits, deadline, readers.enter())
                .await
                .map_err(anyhow::Error::msg)?;
            return Ok((answer, vec![], QueryStatus::Local(None)));
        }
        let own = self.endpoint.id();
        let (mut assigned, missing, expected) = match question.sites().await {
            Some(sites) if !sites.is_empty() => {
                if !self.keep.has_holders() {
                    return self
                        .read_own(Some(sites), sql, readers, limits, deadline)
                        .await;
                }
                let (assigned, missing) = self.named_sites(sites, report).await?;
                let expected = assigned.len() + missing.len();
                (assigned, missing, expected)
            }
            _ => {
                let mut peers = self.board_weights();
                if peers.is_empty() {
                    return self.read_own(None, sql, readers, limits, deadline).await;
                }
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
        let mut parts = Vec::new();
        if let Some(local) = assigned.remove(&own) {
            let named = matches!(local, Work::Sites { .. });
            let inputs = self.site_inputs(local, &guard, deadline).await;
            let (files, progress) = if named { inputs.context(own)? } else { inputs? };
            progress.add_to(&mut status)?;
            parts = files;
        }
        if assigned.is_empty() {
            let answer = owc_query::ask_snapshot(parts, sql, limits, deadline, guard)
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
                parts,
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
        sites: BTreeSet<String>,
        report: &mut Report,
    ) -> Result<(BTreeMap<EndpointId, Work>, Vec<String>)> {
        let mut remaining: BTreeMap<_, _> = sites
            .into_iter()
            .map(|site| {
                let holders = self.keep.holders(&site).into_iter();
                (site, holders)
            })
            .collect();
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
        ensure!(
            !assigned.is_empty(),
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
