use super::{
    Replication, Reply, Request, Session,
    protocol::{HANDSHAKE, TRANSFER, blocking},
};
use anyhow::{Context, Result, ensure};
use iroh::{EndpointId, endpoint::SendStream};
use owc_crawl::Pattern;
use owc_store::{ReadView, SavedWant};
use std::collections::HashMap;
use tokio::time::timeout;

const INDEX_ERROR: u8 = 1;
const TRUNCATED: u8 = 2;
const ROW: usize = 33;
const MAX_BYTES: usize = ROW * owc_crawl::CEILING as usize * 3 + 1;

#[derive(Default)]
struct Capture {
    holders: usize,
    last: usize,
    ready_here: bool,
    ready: bool,
}

#[derive(Default)]
struct Coverage {
    captures: HashMap<[u8; 32], Capture>,
    files: Vec<String>,
    truncated: bool,
}

impl Coverage {
    fn include(&mut self, id: EndpointId, bytes: &[u8]) -> Result<()> {
        let holder = self.files.len() + 1;
        let mut archived = 0;
        let mut indexed = 0;
        for row in bytes[1..].as_chunks::<ROW>().0 {
            let capture = self.captures.entry(row[..32].try_into()?).or_default();
            if capture.last != holder {
                archived += 1;
                capture.holders += 1;
                capture.last = holder;
                capture.ready_here = false;
            }
            if row[32] != 0 && !capture.ready_here {
                indexed += 1;
                capture.ready_here = true;
                capture.ready = true;
            }
        }
        let unit = if archived == 1 { "capture" } else { "captures" };
        let mut file = format!("{id}: {indexed} of {archived} archived {unit} ready");
        if bytes[0] & TRUNCATED != 0 {
            self.truncated = true;
            file.push_str(" (partial: reply cut at the size limit)");
        }
        if bytes[0] & INDEX_ERROR != 0 {
            file.push_str(" (incomplete: indexing failed)");
        }
        self.files.push(file);
        Ok(())
    }
}

impl Replication {
    pub(super) async fn read_want(&self, site: String, name: String) -> Result<Reply> {
        self.settings.read()?;
        ensure!(self.keep.holders(&site).contains(&self.endpoint.id()));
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
        self.settings.read()?;
        let _slot = self.inspections.try_acquire()?;
        let pattern = Pattern::parse(&want.pattern)?;
        let site = want.site()?;
        let writer = self.archive_writer()?;
        let dir = self.dir.clone();
        ensure!(self.keep.holders(&site).contains(&self.endpoint.id()));
        let parts = writer
            .with_store(|s| s.parts())
            .into_iter()
            .filter(|part| part.site == site)
            .collect::<Vec<_>>();
        ensure!(!parts.is_empty(), "no files for {site}");
        blocking(move || {
            let guard = writer.readers().enter();
            let mut data = vec![u8::from(writer.readers().check_rows().is_err())];
            for part in parts {
                if data[0] & TRUNCATED != 0 {
                    break;
                }
                let snapshot = writer
                    .with_store(|s| s.part_snapshot(&part))?
                    .context("site files changed")?;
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
        let mut answered = 0;
        let mut found = Vec::new();
        for &id in holders {
            let result = if id == self.endpoint.id() {
                self.read_want(site.into(), name.into()).await
            } else {
                self.ask(
                    self.address(id).await,
                    Request::FindWant(site.into(), name.into()),
                )
                .await
            };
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
        let scope = if Pattern::parse(&want.pattern)?.single_site().as_deref() == Some(site) {
            ""
        } else {
            "; other sites not counted"
        };
        let asked = holders.len();
        let mut read = Coverage::default();
        for &id in &holders {
            if let Ok(bytes) = self.holder_progress(id, want, end).await {
                read.include(id, &bytes)?;
            }
        }
        let Coverage {
            captures,
            files,
            truncated,
        } = read;
        let answered = files.len();
        let coverage =
            format!("{lookup}; {answered} of {asked} holders answered about captures{scope}");
        if answered == 0 {
            return Ok(format!("want {key}: progress unknown; {coverage}"));
        }
        let state = match note {
            None => "still collecting",
            Some(note) if note.capped => "limit reached",
            Some(_) => "finished",
        };
        let copies = captures
            .values()
            .map(|capture| capture.holders)
            .min()
            .unwrap_or(0);
        let behind = captures.values().filter(|capture| !capture.ready).count();
        let over = (captures.len() as u64).saturating_sub(want.limit);
        let saved = found.iter().filter(|(w, _)| w == want).count();
        let ended = found
            .iter()
            .filter(|(w, e)| w == want && e.as_ref() == note && note.is_some())
            .count();
        let partial = answered < asked || looked_up < asked || truncated || !scope.is_empty();
        let (source, minimum) = if partial {
            ("partial: ", "at least ")
        } else {
            ("", "")
        };
        let excess = if over == 0 && partial {
            "excess unknown".into()
        } else {
            format!("{minimum}{over} over limit")
        };
        let unit = if captures.len() == 1 {
            "capture"
        } else {
            "captures"
        };
        Ok(format!(
            "want {key}: {source}{state}, {minimum}{} {unit}, {excess}, {behind} awaiting indexing in these files; \
             want on {saved} of {asked} holders, latest end note on {ended} of {asked}; \
             captures on {copies} of {asked} holders; {coverage}; files read: {}",
            captures.len(),
            files.join("; ")
        ))
    }
}
