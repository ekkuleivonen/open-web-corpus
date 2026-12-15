use anyhow::{Context, Result, ensure};
use base64::prelude::*;
use iroh_blobs::Hash;
use owc_control::CaptureCoverage;
use owc_crawl::index::{Index, Summary};
use owc_store::fingerprint::{Difference, Fingerprint, LEVELS, Sketch};
use serde::{Deserialize, Serialize};

use super::{
    CONTACTS, Catalogue, Operation, Replication, Reply, Request, Servers, blocking, parsed,
};

#[derive(Clone, Serialize, Deserialize)]
pub(in crate::replication) enum Membership {
    Check,
    Sketch(usize),
    Candidates(Vec<Hash>),
}

#[derive(Default)]
struct Inputs {
    committed: Sketch,
    ready: Option<Sketch>,
}

fn extend(sketch: &mut Sketch, bytes: String, end: usize) -> Result<()> {
    ensure!(bytes.len() <= 8192, "oversized difference sketch");
    sketch
        .extend(
            &BASE64_STANDARD
                .decode(bytes)
                .context("unknown capture coverage")?,
            end,
        )
        .context("unknown capture coverage")
}

fn charge(budget: &mut usize, message: &impl Serialize) -> Result<()> {
    *budget = budget
        .checked_sub(serde_json::to_vec(message)?.len())
        .context("crawl coverage transfer limit exceeded")?;
    Ok(())
}

impl Replication {
    pub(in crate::replication) async fn membership(
        &self,
        crawl: String,
        digest: Hash,
        count: u64,
        check: Membership,
        local: bool,
    ) -> Result<Reply> {
        ensure!(local || self.can_serve_records());
        ensure!(crawl.len() <= 64);
        match &check {
            Membership::Check => (),
            Membership::Sketch(level) => ensure!(*level < LEVELS.len()),
            Membership::Candidates(ids) => ensure!((1..=parsed::BATCH).contains(&ids.len())),
        }
        let db = Index::snapshot(&self.dir)?;
        let (summary, signature) = db.record(&crawl)?.context("missing crawl")?;
        let s = self.sign_record(summary, signature)?.summary;
        if count > s.archived || s.archived - count > parsed::BATCH as u64 {
            return Ok(Reply::Stale);
        }
        blocking(move || {
            let Some(mut inputs) = db.evidence(&s)? else {
                return Ok(Reply::Missing);
            };
            if count < s.archived {
                let mut prefix = inputs.resume()?;
                let scope = s.scope()?;
                let mut current = *digest.as_bytes();
                let mut next = count;
                for (ordinal, id) in db.batch(&s, count, parsed::BATCH, false)? {
                    ensure!(ordinal == next, "missing crawl membership");
                    current = owc_crawl::index::extend(current, id);
                    prefix.remove(scope, id)?;
                    next += 1;
                }
                ensure!(next == s.archived, "missing crawl membership");
                if current != s.digest {
                    return Ok(Reply::Stale);
                }
                inputs = prefix.finish();
            } else if s.digest != *digest.as_bytes() {
                return Ok(Reply::Stale);
            }
            match check {
                Membership::Check => Ok(Reply::Fingerprint(Hash::from_bytes(inputs.value))),
                Membership::Sketch(level) => Ok(Reply::Sketch(
                    BASE64_STANDARD.encode(inputs.section(level)?),
                    None,
                )),
                Membership::Candidates(ids) => {
                    let ids = ids.iter().map(|id| *id.as_bytes()).collect::<Vec<_>>();
                    Ok(Reply::Membership(db.members(&s.crawl, count, &ids)?))
                }
            }
        })
        .await?
    }

    async fn ask_membership(
        &self,
        s: &Summary,
        holders: &Servers,
        check: Membership,
        budget: &mut usize,
    ) -> Result<Reply> {
        let digest = Hash::from_bytes(s.digest);
        let own = self.endpoint.id();
        let local = holders.get(&own);
        for addr in local
            .into_iter()
            .chain(holders.values().filter(|a| a.id != own))
            .take(CONTACTS)
        {
            let result = if addr.id == own {
                self.membership(s.crawl.clone(), digest, s.archived, check.clone(), true)
                    .await
            } else {
                let request =
                    Request::Membership(s.crawl.clone(), digest, s.archived, check.clone());
                charge(budget, &request)?;
                self.ask_bounded(addr.clone(), request, budget).await
            };
            ensure!(*budget > 0, "crawl coverage transfer limit exceeded");
            match result {
                Ok(Reply::Stale | Reply::Refused | Reply::Busy | Reply::Missing) | Err(_) => {
                    continue;
                }
                Ok(reply) => {
                    if addr.id == own {
                        charge(budget, &reply)?;
                    }
                    return Ok(reply);
                }
            }
        }
        Ok(Reply::Missing)
    }

    async fn input_sketch(
        &self,
        coverage: &parsed::Coverage,
        i: usize,
        level: usize,
        budget: &mut usize,
    ) -> Result<Reply> {
        let view = &coverage.plan.views[i];
        let source = view.source.parse()?;
        let version = view.version.parse()?;
        let mut failure = None;
        let mut missing = false;
        if let Some(snapshot) = coverage.local.get(&source) {
            let limits = owc_query::QueryLimits::of_this_machine().map_err(anyhow::Error::msg)?;
            match snapshot.sketch(self, level, limits) {
                Ok(Reply::Missing) => missing = true,
                Ok(reply) => {
                    charge(budget, &reply)?;
                    return Ok(reply);
                }
                Err(err) => failure = Some(err),
            }
        }
        for holder in view.available.iter().take(CONTACTS) {
            let id = holder.parse::<iroh::EndpointId>()?;
            if id == self.endpoint.id() {
                continue;
            }
            let request =
                Request::ParsedV1(Box::new(Operation::SnapshotSketch(source, version, level)));
            charge(budget, &request)?;
            let reply = self
                .ask_bounded(coverage.servers[&id].clone(), request, budget)
                .await;
            ensure!(*budget > 0, "crawl coverage transfer limit exceeded");
            match reply {
                Ok(Reply::Missing) => missing = true,
                Ok(Reply::Busy) => failure = Some(anyhow::anyhow!("SQL holder at capacity")),
                Ok(Reply::Refused) => {
                    failure = Some(anyhow::anyhow!("SQL holder refused the coverage check"))
                }
                Ok(Reply::Stale) => failure = Some(anyhow::anyhow!("stale SQL assignment")),
                Err(err) => failure = Some(err),
                Ok(reply) => return Ok(reply),
            }
        }
        if !missing
            && view.partial.is_none()
            && let Some(error) = failure
        {
            return Err(error);
        }
        Ok(Reply::Missing)
    }

    pub(in crate::replication) async fn compare(
        &self,
        catalogue: &Catalogue,
        coverage: &parsed::Coverage,
        budget: &mut usize,
    ) -> Result<Option<CaptureCoverage>> {
        let views = &coverage.plan.views;
        if coverage.fingerprints.len() != views.len() {
            return Ok(None);
        }
        let mut committed = Fingerprint::default();
        let mut ready = Fingerprint::default();
        for view in views {
            let source: Hash = view.source.parse()?;
            let &(version, all, parsed) = coverage
                .fingerprints
                .get(&source)
                .context("missing SQL fingerprint")?;
            ensure!(
                version.to_string() == view.version && view.parsed <= view.committed,
                "stale SQL assignment"
            );
            committed.combine(*all.as_bytes(), view.committed)?;
            ready.combine(*parsed.as_bytes(), view.parsed)?;
        }
        let records = || catalogue.records.values().filter(|(s, _)| s.archived != 0);
        let mut expected = Fingerprint::default();
        for (s, _) in records() {
            let Some(value) = s.fingerprint else {
                return Ok(None);
            };
            expected.combine(value, s.archived)?;
        }
        if expected.count == 0 {
            return Ok(Some(CaptureCoverage {
                ready_outside: ready.count,
                pending_outside: committed.count - ready.count,
                ..Default::default()
            }));
        }
        if expected == committed && expected == ready {
            for (s, holders) in records() {
                match self
                    .ask_membership(s, holders, Membership::Check, budget)
                    .await?
                {
                    Reply::Fingerprint(point) => ensure!(
                        Some(*point.as_bytes()) == s.fingerprint,
                        "conflicting crawl fingerprint"
                    ),
                    Reply::Missing => return Ok(None),
                    _ => anyhow::bail!("unknown capture coverage"),
                }
            }
            return Ok(Some(CaptureCoverage {
                ready: ready.count,
                archived: expected.count,
                ..Default::default()
            }));
        }
        if expected.count.max(committed.count) > i32::MAX as u64
            || [committed.count, ready.count]
                .iter()
                .any(|n| n.abs_diff(expected.count) > LEVELS[3] as u64)
        {
            return Ok(None);
        }
        let bytes = (views.len() + records().count())
            .saturating_mul(32 << 10)
            .saturating_add(128 << 10);
        if bytes > (*budget / 4).min(crate::replication::sql::COVERAGE_BYTES) {
            return Ok(None);
        }
        let _permit = self
            .sql
            .inputs
            .try_acquire_many(bytes as u32)
            .context("crawl coverage memory limit exceeded")?;
        let mut membership = records().map(|_| Sketch::default()).collect::<Vec<_>>();
        let mut inputs = views.iter().map(|_| Inputs::default()).collect::<Vec<_>>();
        for (level, end) in LEVELS.into_iter().enumerate() {
            for ((s, holders), sketch) in records().zip(&mut membership) {
                match self
                    .ask_membership(s, holders, Membership::Sketch(level), budget)
                    .await?
                {
                    Reply::Sketch(bytes, None) => extend(sketch, bytes, end)?,
                    Reply::Missing => return Ok(None),
                    _ => anyhow::bail!("unknown capture coverage"),
                }
            }
            for (i, input) in inputs.iter_mut().enumerate() {
                match self.input_sketch(coverage, i, level, budget).await? {
                    Reply::Sketch(all, parsed) => {
                        ensure!(
                            parsed.is_some() == (views[i].parsed != views[i].committed),
                            "unknown capture coverage"
                        );
                        extend(&mut input.committed, all, end)?;
                        if let Some(bytes) = parsed {
                            extend(input.ready.get_or_insert_default(), bytes, end)?;
                        }
                    }
                    Reply::Missing => return Ok(None),
                    _ => anyhow::bail!("unknown capture coverage"),
                }
            }
            let Some(all) = Difference::between(
                &expected,
                &committed,
                membership.iter(),
                inputs.iter().map(|i| &i.committed),
                end,
            )?
            else {
                continue;
            };
            let Some(parsed) = Difference::between(
                &expected,
                &ready,
                membership.iter(),
                inputs
                    .iter()
                    .map(|i| i.ready.as_ref().unwrap_or(&i.committed)),
                end,
            )?
            else {
                continue;
            };
            ensure!(
                all.missing
                    .iter()
                    .all(|(id, scope)| parsed.missing.get(id) == Some(scope))
                    && parsed
                        .outside
                        .iter()
                        .all(|(id, scope)| all.outside.get(id) == Some(scope)),
                "conflicting capture coverage"
            );
            ensure!(
                !all.outside.keys().any(|id| parsed.missing.contains_key(id)),
                "duplicate SQL input"
            );
            let candidates = parsed
                .missing
                .keys()
                .chain(all.outside.keys())
                .copied()
                .map(Hash::from_bytes)
                .collect::<Vec<_>>();
            for batch in candidates.chunks(parsed::BATCH) {
                let mut found = vec![None; batch.len()];
                for (s, holders) in records() {
                    let reply = self
                        .ask_membership(s, holders, Membership::Candidates(batch.to_vec()), budget)
                        .await?;
                    let Reply::Membership(matches) = reply else {
                        return Ok(None);
                    };
                    ensure!(matches.len() == batch.len(), "unknown capture coverage");
                    let scope = s.scope()?;
                    for (entry, member) in found.iter_mut().zip(matches) {
                        if member {
                            ensure!(
                                entry.replace(scope).is_none(),
                                "conflicting crawl membership"
                            );
                        }
                    }
                }
                for (id, scope) in batch.iter().zip(found) {
                    if let Some(expected) = parsed.missing.get(id.as_bytes()) {
                        ensure!(
                            scope.as_ref() == Some(expected),
                            "conflicting crawl membership"
                        );
                    } else {
                        ensure!(scope.is_none(), "duplicate SQL input");
                    }
                }
            }
            let outside = parsed.outside.len() as u64;
            let inside = ready
                .count
                .checked_sub(outside)
                .context("conflicting capture coverage")?;
            ensure!(
                inside.checked_add(parsed.missing.len() as u64) == Some(expected.count),
                "conflicting capture coverage"
            );
            let pending_outside = all.outside.len() as u64 - outside;
            ensure!(
                pending_outside <= committed.count - ready.count,
                "conflicting capture coverage"
            );
            return Ok(Some(CaptureCoverage {
                ready: inside,
                archived: expected.count,
                ready_outside: outside,
                pending_outside,
            }));
        }
        Ok(None)
    }
}
