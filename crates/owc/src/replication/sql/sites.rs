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
        sites: BTreeSet<String>,
        guard: &Arc<ReaderGuard>,
        deadline: Instant,
    ) -> Result<(Vec<PartFiles>, Progress)> {
        let keep = self.keep.as_ref().context("not following pieces")?;
        ensure!(!sites.is_empty(), "empty SQL assignment");
        let mut progress = Progress::default();
        for site in &sites {
            progress.age = progress.age.max(keep.agreement(site, self.endpoint.id())?);
        }
        let guard = guard.clone();
        let dir = self.dir.clone();
        let writer = self
            .writer
            .get()
            .and_then(|w| w.upgrade())
            .context("writer stopped")?;
        blocking(move || {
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
        let sites = question
            .sites()
            .await
            .filter(|s| !s.is_empty())
            .context("this build only answers questions that name a site or an address")?;
        ensure!(
            owc_query::references(sql).map_err(anyhow::Error::msg)? == owc_query::Tables::Pages,
            "crawl summaries are not available from site holders"
        );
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
        let mut replies = futures::stream::iter(candidates)
            .map(|(id, names)| async move {
                let reply = if id == own {
                    self.can_answer(names.clone())
                } else {
                    self.ask(self.address(id).await, Request::CanAnswer(names.clone()))
                        .await
                        .unwrap_or(Reply::Refused)
                };
                (id, names, reply)
            })
            .buffer_unordered(CONTACTS);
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
        let mut status = QueryStatus::Holders {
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
        ensure!(assigned.len() <= CONTACTS, "SQL worker limit exceeded");
        let mut work = BTreeMap::new();
        for (id, sites) in assigned {
            work.insert(id, (self.address(id).await, Work::Sites { sites }));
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
}
