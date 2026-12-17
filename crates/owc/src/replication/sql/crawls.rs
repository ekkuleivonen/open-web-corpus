use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use anyhow::{Result, ensure};
use iroh_blobs::Hash;
use owc_store::{Bodies, PartFiles, ReaderGuard, Records};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

use super::{Assignment, Budget, COVERAGE_BYTES, Failure, MAX_METADATA, Reply};

const PAGE: usize = MAX_METADATA / 128;
const CACHE_KEYS: usize = 8192;

#[derive(Default)]
pub(super) struct Cache {
    ids: Mutex<BTreeMap<Hash, Arc<[String]>>>,
    #[cfg(test)]
    pub(super) scans: std::sync::atomic::AtomicUsize,
}

pub(super) fn version(work: &[Assignment]) -> Result<Hash> {
    let mut hash = blake3::Hasher::new();
    serde_json::to_writer(&mut hash, work)?;
    Ok(Hash::from_bytes(*hash.finalize().as_bytes()))
}

fn insert(keys: &mut BTreeSet<String>, id: String, limit: usize) -> Result<(), Failure> {
    if id.len() > 64 || !owc_crawl::file::valid_id(&id) {
        return Err(Failure::InvalidCrawl);
    }
    keys.insert(id);
    if keys.len() > limit {
        return Err(Failure::CrawlKeys);
    }
    Ok(())
}

impl Cache {
    pub(super) async fn required(
        &self,
        version: Hash,
        parts: Vec<PartFiles>,
        guard: &Arc<ReaderGuard>,
        memory: usize,
    ) -> Result<(Vec<PartFiles>, Arc<[String]>), Failure> {
        let limit = (memory / 8).min(COVERAGE_BYTES) / 128;
        if let Some(keys) = self.ids.lock().unwrap().get(&version) {
            if keys.len() > limit {
                return Err(Failure::CrawlKeys);
            }
            return Ok((parts, keys.clone()));
        }
        #[cfg(test)]
        self.scans
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let guard = guard.clone();
        let (cancel, _running) = tokio::sync::oneshot::channel::<()>();
        let (parts, keys) = tokio::task::spawn_blocking(move || {
            let _guard = guard;
            let mut keys = BTreeSet::new();
            for files in &parts {
                for of in &files.archives {
                    let mut records = Records::open(&files.part, &of.archive, Bodies::None)
                        .map_err(|_| Failure::Unreadable)?;
                    while let Some(row) = records.read().map_err(|_| Failure::Unreadable)? {
                        if cancel.is_closed() {
                            return Err(Failure::Unreadable);
                        }
                        insert(&mut keys, row.record.crawl, limit)?;
                    }
                }
            }
            Ok((parts, Arc::<[String]>::from_iter(keys)))
        })
        .await
        .map_err(|_| Failure::Unreadable)??;
        if keys.len() <= CACHE_KEYS {
            let mut cache = self.ids.lock().unwrap();
            if cache.len() >= 64
                || cache.values().map(|v| v.len()).sum::<usize>() + keys.len() > CACHE_KEYS
            {
                cache.clear();
            }
            cache.insert(version, keys.clone());
        }
        Ok((parts, keys))
    }
}

pub(super) fn check(known: &BTreeSet<&str>, required: &[String]) -> Result<()> {
    ensure!(
        required.iter().all(|id| known.contains(id.as_str())),
        "incomplete SQL coverage: missing required crawl summary"
    );
    Ok(())
}

pub(super) async fn send(
    tx: &mut (impl AsyncWrite + Unpin),
    budget: &Budget,
    ids: &[String],
) -> Result<()> {
    for page in ids.chunks(PAGE) {
        let mut bytes = serde_json::to_vec(&Reply::SqlCrawls(page.to_vec()))?;
        bytes.push(b'\n');
        ensure!(
            bytes.len() <= MAX_METADATA,
            "SQL reply message limit exceeded"
        );
        budget.charge(bytes.len(), true)?;
        tx.write_all(&bytes).await?;
    }
    Ok(())
}

#[derive(Debug)]
pub(super) struct Refusal(&'static str);

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

pub(super) async fn ready(
    rx: impl AsyncRead + Unpin,
    budget: &Budget,
    known: Option<&BTreeSet<&str>>,
) -> Result<Option<super::Progress>> {
    let max = if known.is_some() { MAX_METADATA } else { 128 };
    let mut input = BufReader::new(budget.reader(rx));
    let mut bytes = Vec::new();
    let mut checked = known.is_none();
    loop {
        bytes.clear();
        (&mut input)
            .take(max as u64 + 1)
            .read_until(b'\n', &mut bytes)
            .await?;
        ensure!(bytes.len() <= max, "SQL reply message limit exceeded");
        if bytes.is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "incomplete SQL holder reply",
            )
            .into());
        }
        let more = bytes.ends_with(b"\n");
        match serde_json::from_slice(&bytes)? {
            Reply::Ready if checked && !more => return Ok(None),
            Reply::Answering(progress) if known.is_none() && !more => return Ok(Some(progress)),
            Reply::SqlCrawls(required) if more && let Some(known) = known => {
                ensure!(
                    !required.is_empty() && required.len() <= PAGE,
                    "invalid SQL crawl ID page"
                );
                check(known, &required)?;
                checked = true;
            }
            Reply::SqlError(failure) => anyhow::bail!(failure.message()),
            Reply::Stale => anyhow::bail!(Refusal("SQL snapshot is stale or missing")),
            Reply::Refused | Reply::Busy => anyhow::bail!(Refusal(
                "worker refused SQL: check permission, capacity and supported operations"
            )),
            _ => anyhow::bail!(
                "worker refused SQL: check permission, capacity and supported operations"
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn all_crawl_id_pages_and_the_final_confirmation_are_required() -> Result<()> {
        let ids: Vec<_> = (0..=PAGE).map(|i| format!("{i:x}p1")).collect();
        let mut known: BTreeSet<_> = ids.iter().map(String::as_str).collect();
        let mut bytes = Vec::new();
        let budget = Budget::new(4 * MAX_METADATA);
        let empty = serde_json::to_vec(&Reply::Ready)?;
        assert!(ready(&empty[..], &budget, Some(&known)).await.is_err());
        let limit = serde_json::to_vec(&Reply::SqlError(Failure::CrawlKeys))?;
        let error = ready(&limit[..], &budget, Some(&known)).await.unwrap_err();
        assert_eq!(error.to_string(), "worker SQL crawl key limit exceeded");
        send(&mut bytes, &budget, &ids).await?;
        assert!(ready(&bytes[..], &budget, Some(&known)).await.is_err());
        serde_json::to_writer(&mut bytes, &Reply::Ready)?;
        ready(&bytes[..], &budget, Some(&known)).await?;
        known.remove(ids[PAGE].as_str());
        let error = ready(&bytes[..], &budget, Some(&known)).await.unwrap_err();
        assert!(error.to_string().contains("missing required crawl summary"));
        Ok(())
    }

    #[test]
    fn the_crawl_key_budget_counts_distinct_valid_ids() {
        let mut keys = BTreeSet::new();
        for _ in 0..2 {
            assert!(insert(&mut keys, "1p1".into(), 1).is_ok());
        }
        assert!(matches!(
            insert(&mut keys, "invalid".into(), 1),
            Err(Failure::InvalidCrawl)
        ));
        assert!(matches!(
            insert(&mut keys, "2p1".into(), 1),
            Err(Failure::CrawlKeys)
        ));
    }
}
