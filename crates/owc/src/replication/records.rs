mod catalogue;
pub(super) use catalogue::{DIRECTORY, List, Membership, Notice};
use std::{
    collections::BTreeMap,
    io::BufReader,
    time::{Duration, UNIX_EPOCH},
};

use anyhow::{Context, Result, ensure};
use iroh::{Signature, endpoint::Connection};
use iroh_blobs::Hash;
use owc_crawl::index::{self as records, Index, Summary};
use owc_parse::PARSER_VERSION;
use serde::{Deserialize, Serialize};
use tokio::{
    io::AsyncWriteExt,
    time::{MissedTickBehavior, interval},
};

use super::{
    History, INDEX, Limits, Replication, Reply, Statements, index,
    maintain::{Contributions, Work},
    parsed::{self, Operation, Outcome},
    protocol::{MAX_METADATA, blocking},
};

const BLOCK: usize = 1024;

#[derive(Default)]
pub(super) struct Round {
    changed: Option<i64>,
    refresh: Option<i64>,
    pending: BTreeMap<String, u64>,
}

impl Round {
    fn due(&mut self, db: &Index, full: bool) -> Result<Vec<(Summary, bool)>> {
        let mut rows: Vec<(i64, Summary, bool)> = Vec::new();
        let mut add = |batch: Vec<(i64, Summary)>, refresh| {
            for (number, s) in batch {
                if let Some((_, _, r)) = rows.iter_mut().find(|(n, _, _)| *n == number) {
                    *r |= refresh;
                } else {
                    rows.push((number, s, refresh));
                }
            }
        };
        if self.changed.is_some() {
            add(db.due(i64::MAX, true, 4)?, false);
        }
        let dirty = db.due(self.changed.unwrap_or(i64::MAX), true, 16)?;
        self.changed = (dirty.len() == 16).then(|| dirty.last().unwrap().0);
        add(dirty, false);
        if full || self.refresh.is_some() {
            let batch = db.due(self.refresh.unwrap_or(i64::MAX), false, 8)?;
            self.refresh = (batch.len() == 8).then(|| batch.last().unwrap().0);
            add(batch, true);
        }
        Ok(rows.into_iter().map(|(_, s, r)| (s, r)).collect())
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Signed {
    pub summary: Summary,
    pub signature: Signature,
}

#[derive(Default, Serialize, Deserialize)]
struct Receipts {
    version: Option<Hash>,
    history: History,
    #[serde(default)]
    superseded: bool,
}

impl Signed {
    fn version(&self) -> Hash {
        Hash::new(self.signature.to_bytes())
    }

    pub(in crate::replication) fn message(secret: [u8; 32], summary: &Summary) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(&(
            "owc:crawl:v1",
            Hash::new(secret),
            summary,
        ))?)
    }

    fn verify(&self, secret: [u8; 32], network_id: [u8; 32]) -> Result<()> {
        let s = &self.summary;
        ensure!(
            s.fleet.network_id == network_id,
            "wrong network for crawl starter"
        );
        s.validate()?;
        s.peer.verify(&Self::message(secret, s)?, &self.signature)?;
        Ok(())
    }
}

impl Replication {
    pub(super) fn signed_record(&self, id: &str) -> Result<Option<Signed>> {
        let Some(db) = Index::read(&self.dir)? else {
            return Ok(None);
        };
        let Some((summary, signature)) = db.record(id)? else {
            return Ok(None);
        };
        self.sign_record(summary, signature).map(Some)
    }

    fn sign_record(&self, summary: Summary, signature: Option<Signature>) -> Result<Signed> {
        let signature = match signature {
            None => {
                ensure!(
                    summary.peer == self.endpoint.id() && summary.fleet == self.fleets.own.binding
                );
                self.endpoint
                    .secret_key()
                    .sign(&Signed::message(self.secret, &summary)?)
            }
            Some(signature) => signature,
        };
        let signed = Signed { summary, signature };
        signed.verify(self.secret, self.fleets.own.binding.network_id)?;
        Ok(signed)
    }

    pub(super) fn can_serve_records(&self) -> bool {
        Limits::read(&self.dir)
            .is_ok_and(|l| l.allows(INDEX) && l.fits_in_memory(MAX_METADATA as u64))
    }

    pub(super) fn can_send_record(&self, signed: &Signed) -> bool {
        Limits::read(&self.dir).is_ok_and(|limits| {
            (signed.summary.peer == self.endpoint.id() || limits.allows(INDEX))
                && limits.fits_in_memory(MAX_METADATA as u64)
        })
    }

    pub(super) async fn check_record(&self, signed: &Signed) -> Result<Reply> {
        ensure!(self.can_send_record(signed));
        signed.verify(self.secret, self.fleets.own.binding.network_id)?;
        let summary = &signed.summary;
        let mut stored = false;
        if let Some(local) = self.signed_record(&summary.crawl)? {
            if local.summary == *summary {
                let dir = self.dir.clone();
                blocking(move || {
                    Index::read(&dir)?
                        .context("missing crawl index")?
                        .verify(&local.summary)
                })
                .await??;
                stored = true;
            } else if local.summary.succeeds(summary) {
                return Ok(Reply::NewerRecord(Box::new(local)));
            } else if !summary.succeeds(&local.summary) {
                return Ok(Reply::Stale);
            }
        }
        Ok(Reply::State(self.statement(signed, stored)))
    }

    pub(super) async fn provide_record(&self, conn: &Connection, signed: &Signed) -> Result<()> {
        let (mut send, mut recv) = conn.accept_bi().await?;
        let mut offset = u64::from_be_bytes(
            recv.read_to_end(8)
                .await?
                .try_into()
                .map_err(|_| anyhow::anyhow!("invalid crawl offset"))?,
        );
        ensure!(offset <= signed.summary.archived);
        let index = Index::read(&self.dir)?.context("missing crawl index")?;
        while offset < signed.summary.archived {
            ensure!(self.can_send_record(signed));
            let batch = index.batch(&signed.summary, offset, BLOCK, false)?;
            ensure!(!batch.is_empty());
            let mut bytes = Vec::with_capacity(32 * batch.len());
            for (at, id) in batch {
                ensure!(at == offset);
                bytes.extend(id);
                offset += 1;
            }
            send.write_all(&bytes).await?;
        }
        send.finish()?;
        Ok(())
    }

    pub(super) async fn receive_record(
        &self,
        conn: &Connection,
        signed: Signed,
        statements: Statements,
    ) -> Result<Reply> {
        #[cfg(test)]
        if self.record_write.try_lock().is_err() {
            self.reached_gate.notify_one();
        }
        let _permit = self.record_write.lock().await;
        ensure!(self.can_serve_records());
        signed.verify(self.secret, self.fleets.own.binding.network_id)?;
        self.verify(&signed, &statements)?;
        ensure!(statements.get(&conn.remote_id()).is_some_and(|s| s.stored));
        let s = &signed.summary;
        ensure!(s.peer != self.endpoint.id());
        let start = match self.signed_record(&s.crawl)? {
            Some(old) if old.summary == *s => return self.check_record(&signed).await,
            Some(old) if s.succeeds(&old.summary) => {
                let dir = self.dir.clone();
                tokio::task::spawn_blocking(move || {
                    Index::read(&dir)?
                        .context("missing crawl index")?
                        .verify(&old.summary)?;
                    Ok::<_, anyhow::Error>(old.summary.archived)
                })
                .await??
            }
            Some(_) => return Ok(Reply::Stale),
            None => 0,
        };
        let length = (s.archived - start) * 32;
        let _space = self.reserve(length)?;
        ensure!(self.allows(INDEX, length.max(1)));
        let stage = tempfile::tempfile_in(&self.dir)?;
        if length != 0 {
            let mut file = tokio::fs::File::from_std(stage);
            let (mut send, mut recv) = conn.open_bi().await?;
            send.write_all(&start.to_be_bytes()).await?;
            send.finish()?;
            let mut n = 0;
            while let Some(chunk) = recv.read_chunk(BLOCK * 32).await? {
                n += chunk.len() as u64;
                ensure!(n <= length);
                file.write_all(&chunk).await?;
            }
            ensure!(n == length);
            file.flush().await?;
            use tokio::io::AsyncSeekExt;
            file.rewind().await?;
            return self
                .install_record(signed, statements, start, file.into_std().await)
                .await;
        }
        self.install_record(signed, statements, start, stage).await
    }

    async fn install_record(
        &self,
        signed: Signed,
        statements: Statements,
        start: u64,
        stage: std::fs::File,
    ) -> Result<Reply> {
        let dir = self.dir.clone();
        let used = self.used.clone();
        let limits = Limits::read(&dir).map_err(anyhow::Error::msg)?;
        ensure!(self.can_serve_records());
        let space = limits
            .after_storing(self.used())
            .space(&dir)
            .context("cannot check space")?;
        let record = signed.clone();
        let receipts = serde_json::to_vec(&Receipts {
            version: Some(record.version()),
            superseded: false,
            history: History {
                statements,
                ..Default::default()
            },
        })?;
        tokio::task::spawn_blocking(move || {
            index::transaction(&dir, &used, records::DATABASE, space, |tx| {
                records::install(
                    tx,
                    &record.summary,
                    record.signature,
                    &receipts,
                    start,
                    BufReader::new(stage),
                )?;
                ensure!(Limits::read(&dir).is_ok_and(|l| l.allows(INDEX)));
                Ok(())
            })
        })
        .await??;
        Ok(Reply::State(self.statement(&signed, true)))
    }

    pub(super) fn retire_record(&self, old: &Signed, new: &Signed) -> Result<()> {
        new.verify(self.secret, self.fleets.own.binding.network_id)?;
        ensure!(old.summary.peer != self.endpoint.id() && new.summary.succeeds(&old.summary));
        let receipts = Receipts {
            version: Some(old.version()),
            superseded: true,
            ..Default::default()
        };
        Index::protect(&self.dir, &old.summary, &serde_json::to_vec(&receipts)?)
    }

    async fn protect_record(
        &self,
        previous: Option<Vec<u8>>,
        signed: &Signed,
        contributions: &Contributions,
        now: u64,
        full: bool,
    ) -> Result<bool> {
        let mut receipts: Receipts = previous
            .as_deref()
            .map(serde_json::from_slice)
            .transpose()?
            .unwrap_or_default();
        let version = signed.version();
        let history = &mut receipts.history;
        if receipts.version == Some(version)
            && (receipts.superseded
                || (!full && history.statements.contains_key(&self.endpoint.id())))
        {
            return Ok(false);
        }
        if receipts.version != Some(version) {
            history
                .previous
                .retain(|id| history.offline.contains_key(id));
            history.previous.extend(
                history
                    .statements
                    .iter()
                    .filter_map(|(id, s)| s.stored.then_some(*id)),
            );
            history.statements.clear();
            receipts.version = Some(version);
        }
        self.verify(signed, &history.statements)?;
        let own = self.endpoint.id();
        if history
            .statements
            .get(&own)
            .is_none_or(|s| !s.stored || s.addr != self.endpoint.addr())
        {
            history.statements.insert(own, self.statement(signed, true));
        }
        self.top_up(
            contributions,
            Work::Crawl(signed),
            1 + signed.summary.archived * 32,
            now,
            history,
            &Default::default(),
        )
        .await?;
        let bytes = serde_json::to_vec(&receipts)?;
        if previous.as_ref() != Some(&bytes) {
            Index::protect(&self.dir, &signed.summary, &bytes)?;
        }
        Ok(true)
    }

    async fn progress_record(
        &self,
        summary: &Summary,
        contributions: &Contributions,
    ) -> Result<()> {
        if summary.peer != self.endpoint.id() {
            return Ok(());
        }
        let finished = if summary.parser == PARSER_VERSION {
            summary.archived == summary.indexed
        } else {
            summary.finished_at.is_some()
        };
        if finished && (summary.archived == 0 || summary.fingerprint.is_some()) {
            return Ok(());
        }
        let dir = self.dir.clone();
        let old = summary.clone();
        let mut index = blocking(move || -> Result<_> {
            let mut index = Index::open(&dir)?;
            index.upgrade(&old)?;
            Ok(index)
        })
        .await??;
        if finished {
            return Ok(());
        }
        let site = summary.site()?;
        let mut heads = None;
        let mut offset = self
            .record_round
            .lock()
            .unwrap()
            .pending
            .remove(&summary.crawl)
            .unwrap_or_default();
        for _ in 0..8 {
            if offset >= summary.archived {
                return Ok(());
            }
            let batch = index.batch(summary, offset, parsed::BATCH, true)?;
            let Some((last, _)) = batch.last() else {
                return Ok(());
            };
            offset = last + 1;
            let ids = batch.iter().map(|(_, id)| *id).collect::<Vec<_>>();
            let op = Operation::Outcomes(PARSER_VERSION, site.clone(), None, ids.clone());
            let mut ready = Vec::new();
            let mut budget = MAX_METADATA;
            if let Ok(Reply::Outcomes(answer)) = self
                .exchange_parsed(self.endpoint.addr(), op, &mut budget)
                .await
                && answer.len() == ids.len()
            {
                ready.extend(
                    ids.iter()
                        .zip(answer)
                        .filter_map(|(id, state)| (state == Outcome::Ready).then_some(*id)),
                );
            }
            if ready.len() != ids.len() {
                let heads = match &heads {
                    Some(heads) => heads,
                    None => heads.insert(
                        self.writer_heads(&site, self.index_roots(contributions), true)
                            .await
                            .ok(),
                    ),
                };
                if let Some(heads) = heads {
                    ready.extend(heads.confirmed(self, &site, &ids).await?);
                }
            }
            if !ready.is_empty() {
                index.confirmed(&summary.crawl, &ready)?;
            }
            tokio::task::yield_now().await;
        }
        if offset < summary.archived {
            self.record_round
                .lock()
                .unwrap()
                .pending
                .insert(summary.crawl.clone(), offset);
        }
        Ok(())
    }

    pub(super) async fn maintain_records(
        &self,
        contributions: &Contributions,
        now: u64,
        full: bool,
    ) -> Result<()> {
        let Some(index) = Index::read(&self.dir)? else {
            return Ok(());
        };
        let mut directory = super::routes::Directory::default();
        let roots = self.index_roots(contributions);
        let records = self.record_round.lock().unwrap().due(&index, full)?;
        let alone = roots.keys().all(|id| *id == self.endpoint.id())
            && contributions.keys().all(|id| *id == self.endpoint.id());
        for (summary, _) in &records {
            if let Err(error) = self.progress_record(summary, contributions).await {
                eprintln!("owc: checking crawl {}: {error:#}", summary.crawl);
            }
        }
        for (summary, refresh) in records {
            tokio::task::yield_now().await;
            let receipts = index.receipts(&summary.crawl)?;
            if alone && receipts.is_none() {
                continue;
            }
            let signed = self
                .signed_record(&summary.crawl)?
                .context("missing crawl record")?;
            if !self.can_send_record(&signed) {
                continue;
            }
            match self
                .protect_record(receipts, &signed, contributions, now, refresh)
                .await
            {
                Ok(true) if self.can_serve_records() => {
                    self.publish_record(&signed, &roots, &mut directory).await?
                }
                Ok(_) => (),
                Err(error) => eprintln!("owc: protecting crawl {}: {error:#}", summary.crawl),
            }
        }
        Ok(())
    }

    pub(super) async fn protect_records(&self, contributions: impl Fn() -> Contributions) {
        let mut periodic = interval(Duration::from_secs(2));
        periodic.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut last = None;
        let mut holders = Vec::new();
        loop {
            tokio::select! {
                _ = periodic.tick() => (),
                _ = self.records_changed.notified() => (),
            }
            let contributions = contributions();
            let available = contributions
                .iter()
                .filter_map(|(id, contribution)| {
                    super::maintain::willing(contribution, INDEX, 1).then_some(*id)
                })
                .collect::<Vec<_>>();
            let now = UNIX_EPOCH.elapsed().unwrap_or_default().as_secs();
            let full = holders != available || last.is_none_or(|t| now.saturating_sub(t) >= 60);
            if full {
                holders = available;
                last = Some(now);
            }
            if let Err(e) = self.maintain_records(&contributions, now, full).await {
                eprintln!("owc: crawl index: {e:#}");
            }
        }
    }
}
