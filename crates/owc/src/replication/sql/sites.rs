use super::*;
use crate::replication::{Request, protocol::blocking};
use owc_store::{Part, PartFiles, ReadView, ReaderGuard};

#[derive(Debug, Default, Serialize, Deserialize, Clone)]
pub(in crate::replication) struct Progress {
    ready: u64,
    archived: u64,
    age: Option<u64>,
}

impl Progress {
    pub(super) fn add_to(&self, status: &mut QueryStatus) -> Result<()> {
        let QueryStatus::Holders {
            captures,
            agreed_seconds_ago,
            ..
        } = status
        else {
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
        *agreed_seconds_ago = (*agreed_seconds_ago).max(self.age);
        Ok(())
    }
}

impl Replication {
    pub(in crate::replication) fn can_answer(&self, mut sites: Vec<String>) -> Reply {
        let Some(keep) = &self.keep else {
            return Reply::Refused;
        };
        let free = self.sql.workers.available_permits();
        if free == 0 || self.worker_limits().is_err() || self.readers().is_none() {
            return Reply::Busy;
        }
        sites.retain(|site| keep.agreement(site, self.endpoint.id()).is_ok());
        Reply::Available(free, sites)
    }

    pub(super) async fn site_inputs(
        &self,
        work: Work,
        guard: &Arc<ReaderGuard>,
        deadline: Instant,
    ) -> Result<(Vec<PartFiles>, Progress)> {
        let keep = self.keep.as_ref().context("not following pieces")?;
        let own = self.endpoint.id();
        let mut progress = Progress::default();
        if let Work::Sites { sites } = &work {
            ensure!(!sites.is_empty(), "empty SQL assignment");
            for site in sites {
                progress.age = progress.age.max(keep.agreement(site, own)?);
            }
        }
        let guard = guard.clone();
        let dir = self.dir.clone();
        let writer = self
            .writer
            .get()
            .and_then(|w| w.upgrade())
            .context("writer stopped")?;
        blocking(move || {
            let sites = match work {
                Work::Sites { sites } => sites,
                Work::All { peers } => {
                    ensure!(
                        peers.len() <= crate::replication::reports::LIMIT
                            && peers.contains_key(&own),
                        "invalid SQL peer list"
                    );
                    let board: Vec<_> = peers
                        .into_iter()
                        .map(|(id, weight)| owc_ranking::Peer {
                            id: id.to_string(),
                            weight,
                        })
                        .collect();
                    let own = own.to_string();
                    writer
                        .with_store(|s| s.parts())
                        .into_iter()
                        .filter(|part| *part == Part::whole_site(&part.site))
                        .map(|part| part.site)
                        .filter(|site| {
                            owc_ranking::ranking(&board, site.as_bytes()).first() == Some(&own)
                        })
                        .collect()
                }
                Work::Published(_) => anyhow::bail!("not a site assignment"),
            };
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
        ensure!(
            owc_query::references(sql).map_err(anyhow::Error::msg)? == owc_query::Tables::Pages,
            "crawl summaries are not available from site holders"
        );
        if !question.reads_collection {
            let answer = owc_query::ask_snapshot(vec![], sql, limits, deadline, readers.enter())
                .await
                .map_err(anyhow::Error::msg)?;
            return Ok((answer, vec![], QueryStatus::Local(None)));
        }
        let own = self.endpoint.id();
        let (mut assigned, missing, expected) = match question.sites().await {
            Some(sites) if !sites.is_empty() => {
                let (assigned, missing) = self.named_sites(sites, report).await?;
                let expected = assigned.len() + missing.len();
                (assigned, missing, expected)
            }
            _ => {
                let mut peers = self.board_weights();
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
        let mut status = QueryStatus::Holders {
            expected: expected as u64,
            answered: assigned.len() as u64,
            missing,
            captures: Default::default(),
            agreed_seconds_ago: None,
        };
        let guard = readers.enter();
        let mut parts = Vec::new();
        if let Some(local) = assigned.remove(&own) {
            let (files, progress) = self.site_inputs(local, &guard, deadline).await?;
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
            assigned.len() <= crate::replication::reports::LIMIT,
            "SQL worker limit exceeded"
        );
        let mut work = BTreeMap::new();
        for (id, assignment) in assigned {
            work.insert(id, (self.address(id).await, assignment));
        }
        let plan = question.distribute(&[]).map_err(anyhow::Error::msg)?;
        self.execute_tasks(
            Tasks {
                plan,
                parts,
                guard,
                work,
                keys: None,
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
        report: &Report,
    ) -> Result<(BTreeMap<EndpointId, Work>, Vec<String>)> {
        let own = self.endpoint.id();
        let keep = self.keep.as_ref().unwrap();
        let mut candidates = BTreeMap::<_, Vec<_>>::new();
        for site in &sites {
            for id in keep
                .holders(site)
                .into_iter()
                .filter(|id| !report.unavailable.contains(id))
            {
                candidates.entry(id).or_default().push(site.clone());
            }
        }
        let mut replies = self.sql_availability(candidates);
        let mut choices = BTreeMap::<String, (usize, bool, EndpointId)>::new();
        while let Some((id, names, reply)) = replies.next().await {
            if let Reply::Available(free, available) = reply {
                for site in available {
                    ensure!(
                        names.binary_search(&site).is_ok(),
                        "unassigned site in availability reply"
                    );
                    let candidate = (free, id == own, id);
                    let best = choices.entry(site).or_insert(candidate);
                    *best = (*best).max(candidate);
                }
            }
            if choices.len() == sites.len() && choices.values().all(|c| c.0 == stats::CAPACITY) {
                break;
            }
        }
        let missing: Vec<_> = sites
            .iter()
            .filter(|s| !choices.contains_key(*s))
            .cloned()
            .collect();
        ensure!(
            !choices.is_empty(),
            "0 of {} peers answered; no ready holder for {}",
            missing.len(),
            missing.join(", ")
        );
        let mut assigned = BTreeMap::<_, BTreeSet<_>>::new();
        for (site, (_, _, id)) in choices {
            assigned.entry(id).or_default().insert(site);
        }
        Ok((
            assigned
                .into_iter()
                .map(|(id, sites)| (id, Work::Sites { sites }))
                .collect(),
            missing,
        ))
    }
}
