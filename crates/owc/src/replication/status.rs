use super::{
    Replication, Reply, Request, Session,
    protocol::{HANDSHAKE, TRANSFER, blocking},
};
use anyhow::{Context, Result, ensure};
use futures::{StreamExt, stream};
use iroh::{EndpointId, endpoint::SendStream};
use owc_crawl::Pattern;
use owc_store::{ReadView, SavedWant};
use std::collections::HashMap;
use tokio::time::timeout;

const INDEX_ERROR: u8 = 1;
const TRUNCATED: u8 = 2;
const ROW: usize = 33;
const MAX_BYTES: usize = ROW * owc_crawl::CEILING as usize * 3 + 1;

impl Replication {
    pub(super) async fn read_want(&self, site: String, name: String) -> Result<Reply> {
        ensure!(self.may_share());
        let writer = self.archive_writer()?;
        let found = blocking(move || writer.with_store(|s| s.wants(&site)))
            .await??
            .into_iter()
            .find(|(want, _)| want.name == name);
        Ok(found.map_or(Reply::Missing, |(want, end)| Reply::Want(want, end)))
    }

    pub(super) async fn progress(
        &self,
        want: SavedWant,
        end: Option<i64>,
        max_bytes: usize,
    ) -> Result<Vec<u8>> {
        ensure!(self.may_share());
        let _slot = self.inspections.try_acquire()?;
        let pattern = Pattern::parse(&want.pattern)?;
        let site = pattern.single_site();
        let writer = self.archive_writer()?;
        let dir = self.dir.clone();
        let own = self.endpoint.id();
        let incomplete = self.keep.recovery.incomplete(&want);
        let parts = writer
            .with_store(|s| s.parts())
            .into_iter()
            .filter(|part| {
                site.as_ref().is_none_or(|name| name == &part.site)
                    && self.keep.holders(&part.site).contains(&own)
            })
            .collect::<Vec<_>>();
        blocking(move || {
            let guard = writer.readers().enter();
            let mut data = vec![u8::from(
                incomplete || writer.readers().check_rows().is_err(),
            )];
            for part in parts {
                if data[0] & TRUNCATED != 0 {
                    break;
                }
                let Some(snapshot) = writer.with_store(|s| s.part_snapshot(&part))? else {
                    continue;
                };
                let ready =
                    match ReadView::open(&dir, part, Some(&guard)).and_then(|(view, read)| {
                        read.check()?;
                        Ok(view.ready)
                    }) {
                        Ok(ready) => ready,
                        Err(_) => {
                            data[0] |= INDEX_ERROR;
                            0
                        }
                    };
                snapshot.each_record(|row| {
                    if row.record.observed_at >= want.began
                        && end.is_none_or(|until| row.record.observed_at <= until)
                        && row
                            .record
                            .url
                            .parse()
                            .is_ok_and(|url| pattern.matches(&url))
                    {
                        if data.len() + ROW > max_bytes {
                            data[0] |= TRUNCATED;
                            return Ok(());
                        }
                        data.extend_from_slice(&row.capture_id);
                        data.push(u8::from(row.sequence <= ready));
                    }
                    Ok(())
                })?;
            }
            Ok(data)
        })
        .await?
    }

    pub(super) async fn serve_progress(
        &self,
        mut tx: SendStream,
        want: SavedWant,
        end: Option<i64>,
    ) -> Result<()> {
        let bytes = self.progress(want, end, MAX_BYTES).await?;
        timeout(TRANSFER, tx.write_all(&bytes)).await??;
        tx.finish()?;
        timeout(HANDSHAKE, tx.stopped()).await??;
        Ok(())
    }

    async fn holder_progress(
        &self,
        id: EndpointId,
        want: &SavedWant,
        end: Option<i64>,
    ) -> Result<Vec<u8>> {
        if id == self.endpoint.id() {
            return self.progress(want.clone(), end, MAX_BYTES).await;
        }
        let (_conn, mut rx) = self
            .begin(
                self.address(id).await,
                &Session::Progress(want.clone(), end),
            )
            .await?;
        let data = timeout(TRANSFER, rx.read_to_end(MAX_BYTES)).await??;
        ensure!(!data.is_empty() && (data.len() - 1).is_multiple_of(ROW));
        Ok(data)
    }

    pub(super) async fn saved_copies(
        &self,
        holders: &[EndpointId],
        site: &str,
        name: &str,
    ) -> (Vec<(SavedWant, Option<owc_store::EndNote>)>, usize) {
        let mut replies = stream::iter(holders.iter().copied())
            .map(|id| async move {
                if id == self.endpoint.id() {
                    self.read_want(site.into(), name.into()).await
                } else {
                    self.ask(
                        self.address(id).await,
                        Request::FindWant(site.into(), name.into()),
                    )
                    .await
                }
            })
            .buffer_unordered(3);
        let mut answered = 0;
        let mut found = Vec::new();
        while let Some(result) = replies.next().await {
            if matches!(result, Ok(Reply::Missing)) {
                answered += 1;
            } else if let Ok(Reply::Want(want, note)) = result
                && want.name == name
                && want.site().ok().as_deref() == Some(site)
            {
                answered += 1;
                found.push((want, note));
            }
        }
        (found, answered)
    }

    pub(crate) async fn want_status(&self, key: &str) -> Result<String> {
        let (site, name) = key.split_once('/').context("use the printed SITE/NAME")?;
        ensure!(
            !site.is_empty() && !name.is_empty(),
            "use the printed SITE/NAME"
        );

        let holders = self.keep.holders(site);
        let (found, looked_up) = self.saved_copies(&holders, site, name).await;
        let lookup = format!(
            "{looked_up} of {} holders answered about the want",
            holders.len()
        );
        let Some((want, _)) = found.iter().min_by_key(|(want, _)| want.began) else {
            return Ok(format!("want {key}: progress unknown; {lookup}"));
        };
        let note = found
            .iter()
            .filter(|(w, _)| w == want)
            .filter_map(|(_, end)| end.as_ref())
            .max_by_key(|note| (note.ended, note.capped));
        let end = note.map(|note| note.ended);
        let targets = Pattern::parse(&want.pattern)?.single_site().map_or_else(
            || self.keep.storage_peers(),
            |site| self.keep.holders(&site),
        );
        let asked = targets.len();
        let mut results = stream::iter(targets)
            .map(|id| self.holder_progress(id, want, end))
            .buffer_unordered(super::routes::FANOUT);
        let mut pages = HashMap::<[u8; 32], (usize, bool)>::new();
        let mut flags = 0;
        let mut answered = 0;
        while let Some(result) = results.next().await {
            let Ok(bytes) = result else { continue };
            flags |= bytes[0];
            answered += 1;
            for row in bytes[1..].as_chunks::<ROW>().0 {
                let (copies, ready) = pages.entry(row[..32].try_into()?).or_default();
                *copies += 1;
                *ready |= row[32] != 0;
            }
        }
        let coverage = format!("{lookup}; {answered} of {asked} holders answered about captures");
        if answered == 0 {
            return Ok(format!("want {key}: progress unknown; {coverage}"));
        }
        let state = match note {
            None => "still collecting",
            Some(note) if note.capped => "limit reached",
            Some(_) => "finished",
        };
        let copies = pages.values().map(|(copies, _)| *copies).min().unwrap_or(0);
        let behind = pages.values().filter(|(_, ready)| !*ready).count();
        let over = (pages.len() as u64).saturating_sub(want.limit);
        let cut = if flags & TRUNCATED != 0 {
            "; reply cut at the size limit"
        } else {
            ""
        };
        let (source, minimum) = if answered < asked || looked_up < holders.len() || !cut.is_empty()
        {
            ("answering holders: ", "at least ")
        } else {
            ("", "")
        };
        let problem = if flags & INDEX_ERROR != 0 {
            "; incomplete: indexing failed"
        } else {
            ""
        };
        Ok(format!(
            "want {key}: {source}{state}, {minimum}{} pages, {over} over limit, {behind} awaiting indexing; captures on {copies} of {} holders; {coverage}{cut}{problem}",
            pages.len(),
            holders.len()
        ))
    }
}
