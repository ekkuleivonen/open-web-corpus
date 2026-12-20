use super::{
    Replication, Session,
    protocol::{HANDSHAKE, TRANSFER, blocking},
};
use anyhow::{Context, Result, ensure};
use iroh::{EndpointId, endpoint::SendStream};
use owc_control::{HolderReadiness, HolderRole, WantState, WantStatus};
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
    readiness: Vec<HolderReadiness>,
    truncated: bool,
}

impl Coverage {
    fn include(&mut self, id: EndpointId, bytes: &[u8], archive: bool, index: bool) -> Result<()> {
        let holder = self.files.len() + 1;
        let mut archived = 0;
        let mut indexed = 0;
        for row in bytes[1..].as_chunks::<ROW>().0 {
            let capture = self.captures.entry(row[..32].try_into()?).or_default();
            if capture.last != holder {
                archived += 1;
                capture.holders += usize::from(archive);
                capture.last = holder;
                capture.ready_here = false;
            }
            if index && row[32] != 0 && !capture.ready_here {
                indexed += 1;
                capture.ready_here = true;
                capture.ready = true;
            }
        }
        let unit = if archived == 1 { "capture" } else { "captures" };
        let mut file = match (archive, index) {
            (true, true) => format!("{id}: {indexed} of {archived} archived {unit} ready"),
            (true, false) => format!("{id}: {archived} archived {unit}"),
            _ => format!("{id}: {indexed} indexed"),
        };
        if bytes[0] & TRUNCATED != 0 {
            self.truncated = true;
            file.push_str(" (partial: reply cut at the size limit)");
        }
        if bytes[0] & INDEX_ERROR != 0 {
            file.push_str(" (incomplete: indexing failed)");
        }
        self.readiness.push(HolderReadiness {
            peer_id: id.to_string(),
            role: match (archive, index) {
                (true, true) => HolderRole::Both,
                (true, false) => HolderRole::Archive,
                _ => HolderRole::Index,
            },
            ready: indexed,
            archived: if archive { archived } else { 0 },
        });
        self.files.push(file);
        Ok(())
    }
}

impl Replication {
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
        let own = self.endpoint.id();
        let index = self.keep.index_holders(&site).contains(&own);
        ensure!(index || self.keep.archive_holders(&site).contains(&own));
        let parts = writer
            .with_store(|s| s.parts())
            .into_iter()
            .filter(|part| part.site == site)
            .collect::<Vec<_>>();

        blocking(move || {
            let guard = writer.readers().enter();
            let mut data = vec![u8::from(index && writer.readers().check_rows().is_err())];
            for part in parts {
                if data[0] & TRUNCATED != 0 {
                    break;
                }
                let snapshot = writer
                    .with_store(|s| s.part_snapshot(&part))?
                    .context("site files changed")?;
                let ready = if !index {
                    0
                } else {
                    match ReadView::open(&dir, part, Some(&guard)).and_then(|(_, read)| {
                        read.check()?;
                        Ok(read.ready_prefix())
                    }) {
                        Ok(ready) => ready,
                        Err(_) => {
                            data[0] |= INDEX_ERROR;
                            0
                        }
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

    pub(crate) async fn want_status(&self, key: &str) -> Result<WantStatus> {
        let (site, name) = key.split_once('/').context("use the printed SITE/NAME")?;
        ensure!(
            !site.is_empty()
                && !name.is_empty()
                && !name.contains('/')
                && !key.chars().any(char::is_control),
            "use the printed SITE/NAME"
        );

        let holders = self.keep.archive_holders(site);
        let indexes = self.keep.index_holders(site);
        let (state, looked_up, saved, ended) = self.dispatch_coverage(site, name).await?;
        let dispatchers = self.keep.dispatch_holders(site).len();
        let lookup = format!("{looked_up} of {dispatchers} holders answered about the want");
        let mut result = WantStatus {
            site: site.into(),
            name: name.into(),
            pattern: None,
            from: None,
            limit: None,
            began: None,
            ended: None,
            updated: None,
            state: WantState::Unknown,
            partial: true,
            captures: 0,
            over_limit: None,
            awaiting_indexing: 0,
            ready_captures: 0,
            want_copies: saved as u64,
            end_note_copies: ended as u64,
            dispatch_holders: dispatchers as u64,
            dispatch_answered: looked_up as u64,
            archive_copies: 0,
            archive_holders: holders.len() as u64,
            archive_answered: 0,
            index_holders: indexes.len() as u64,
            index_answered: 0,
            holders: Vec::new(),
            text: format!("want {key}: progress unknown; {lookup}"),
        };
        let Some(state) = state else {
            return Ok(result);
        };
        let want = &state.want;
        let note = state.end.as_ref();
        let end = note.map(|note| note.ended);
        result.pattern = Some(want.pattern.clone());
        result.from = Some(want.from.clone());
        result.limit = Some(want.limit);
        result.began = Some(want.began);
        result.ended = end;
        result.updated = Some(end.unwrap_or_else(|| state.checkpoint.clock.max(want.began)));
        let scope = if Pattern::parse(&want.pattern)?.single_site().as_deref() == Some(site) {
            ""
        } else {
            "; other sites not counted"
        };
        let asked = holders.len();
        let mut read = Coverage::default();
        let mut answered = 0;
        let mut indexed = 0;
        for &id in holders
            .iter()
            .chain(indexes.iter().filter(|id| !holders.contains(id)))
        {
            if let Ok(bytes) = self.holder_progress(id, want, end).await {
                let archive = holders.contains(&id);
                let index = indexes.contains(&id);
                answered += usize::from(archive);
                indexed += usize::from(index);
                read.include(id, &bytes, archive, index)?;
            }
        }
        read.captures.retain(|_, capture| capture.holders > 0);
        let Coverage {
            captures,
            files,
            readiness,
            truncated,
        } = read;
        let expected = indexes.len();
        let coverage = format!(
            "{lookup}; {answered} of {asked} holders answered about captures; {indexed} of {expected} index holders answered{scope}"
        );
        result.archive_answered = answered as u64;
        result.index_answered = indexed as u64;
        result.holders = readiness;
        if answered == 0 {
            result.text = format!("want {key}: progress unknown; {coverage}");
            return Ok(result);
        }
        let state = match note {
            None => WantState::StillCollecting,
            Some(note) if note.capped => WantState::LimitReached,
            Some(_) => WantState::Finished,
        };
        let copies = captures
            .values()
            .map(|capture| capture.holders)
            .min()
            .unwrap_or(0);
        let behind = captures.values().filter(|capture| !capture.ready).count();
        let over = (captures.len() as u64).saturating_sub(want.limit);
        let partial = indexed < expected
            || answered < asked
            || looked_up < dispatchers
            || truncated
            || !scope.is_empty();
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
        result.state = state;
        result.partial = partial;
        result.captures = captures.len() as u64;
        result.over_limit = (!partial || over > 0).then_some(over);
        result.awaiting_indexing = behind as u64;
        result.ready_captures = result.captures - result.awaiting_indexing;
        result.archive_copies = copies as u64;
        result.text = format!(
            "want {key}: {source}{state}, {minimum}{} {unit}, {excess}, {behind} awaiting indexing in these files; \
             want on {saved} of {dispatchers} holders, latest end note on {ended} of {dispatchers}; \
             captures on {copies} of {asked} holders; {coverage}; files read: {}",
            captures.len(),
            files.join("; ")
        );
        Ok(result)
    }
}
