use super::{
    Replication, Session,
    protocol::{HANDSHAKE, MAX_METADATA, TRANSFER, blocking},
};
use anyhow::{Context, Result, ensure};
use iroh::{EndpointId, endpoint::SendStream};
use owc_control::{CrawlState, CrawlStatus, HolderJob, HolderReadiness};
use owc_crawl::Pattern;
use owc_store::{ReadView, SavedCrawl, Segment};
use std::collections::{BTreeSet, HashMap};
use tokio::time::timeout;

const INDEX_ERROR: u8 = 1;
const TRUNCATED: u8 = 2;
const READY: u8 = 1;
const ARCHIVED: u8 = 2;
const ROW: usize = 33;
const MAX_BYTES: usize = ROW * owc_crawl::CEILING as usize * 3 + 1;

#[derive(Default)]
struct Capture {
    holders: usize,
    fleets: BTreeSet<EndpointId>,
    last: usize,
    archived_here: bool,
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

#[derive(Default)]
struct Holder {
    archived: u64,
    indexed: u64,
    archive: bool,
    index: bool,
    flags: u8,
    separate: bool,
}

impl Coverage {
    fn include(
        &mut self,
        totals: &mut Holder,
        bytes: &[u8],
        fleet: Option<EndpointId>,
        archive: bool,
        index: bool,
    ) -> Result<()> {
        let holder = self.files.len() + 1;
        totals.flags |= bytes[0];
        totals.separate |= archive != index;
        totals.archive |= archive;
        totals.index |= index;
        for row in bytes[1..].as_chunks::<ROW>().0 {
            let id: [u8; 32] = row[..32].try_into()?;
            if self.captures.len() >= MAX_BYTES / ROW && !self.captures.contains_key(&id) {
                totals.flags |= TRUNCATED;
                continue;
            }
            let capture = self.captures.entry(id).or_default();
            if capture.last != holder {
                capture.last = holder;
                capture.archived_here = false;
                capture.ready_here = false;
            }
            let archived = archive && row[32] & ARCHIVED != 0;
            totals.separate |= archive && !archived;
            if archived && !capture.archived_here {
                totals.archived += 1;
                capture.holders += 1;
                capture.fleets.extend(fleet);
                capture.archived_here = true;
            }
            if index && row[32] & READY != 0 && !capture.ready_here {
                totals.indexed += 1;
                capture.ready_here = true;
                capture.ready = true;
            }
        }
        Ok(())
    }

    fn record(&mut self, id: EndpointId, totals: Holder) {
        let Holder {
            archived,
            indexed,
            archive,
            index,
            flags,
            separate,
        } = totals;
        let unit = if archived == 1 { "capture" } else { "captures" };
        let mut file = match (archive, index) {
            (true, true) if separate => {
                format!("{id}: {archived} archived {unit}, {indexed} indexed")
            }
            (true, true) => format!("{id}: {indexed} of {archived} archived {unit} ready"),
            (true, false) => format!("{id}: {archived} archived {unit}"),
            _ => format!("{id}: {indexed} indexed"),
        };
        if flags & TRUNCATED != 0 {
            self.truncated = true;
            file.push_str(" (partial: reply cut at the size limit)");
        }
        if flags & INDEX_ERROR != 0 {
            file.push_str(" (incomplete: indexing failed)");
        }
        self.readiness.push(HolderReadiness {
            peer_id: id.to_string(),
            job: match (archive, index) {
                (true, true) => HolderJob::Both,
                (true, false) => HolderJob::Archiver,
                _ => HolderJob::Indexer,
            },
            ready: indexed,
            archived,
        });
        self.files.push(file);
    }
}

impl Replication {
    pub(super) async fn progress(
        &self,
        crawl: SavedCrawl,
        end: Option<i64>,
        number: u32,
        max_bytes: usize,
    ) -> Result<Vec<u8>> {
        self.settings.read()?;
        let _slot = self.inspections.try_acquire()?;
        let pattern = Pattern::parse(&crawl.pattern)?;
        let root = crawl.site()?;
        if number > 0 {
            ensure!(number < self.segment_count(&root).await?);
        }
        let site = owc_ranking::segment_key(&root, number);
        let writer = self.archive_writer()?;
        let dir = self.dir.clone();
        let own = self.endpoint.id();
        let index = self.keep.indexers(&site).contains(&own);
        let archive = self.keep.archivers(&site).contains(&own);
        ensure!(index || archive);
        let segment = Segment::from_key(&site);
        blocking(move || {
            let guard = writer.readers().enter();
            let mut data = vec![u8::from(index && writer.readers().check_rows().is_err())];
            if let Some(snapshot) = writer.with_store(|s| s.segment_snapshot(&segment))? {
                let ready = if !index {
                    0
                } else {
                    match ReadView::open(&dir, segment, Some(&guard)).and_then(|(_, read)| {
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
                let mut pending = HashMap::new();
                snapshot.each_record(|row| {
                    if row.record.observed_at >= crawl.began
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
                        let mut flags = if row.sequence <= ready { READY } else { 0 };
                        if archive {
                            if row.archived {
                                flags |= ARCHIVED;
                            } else {
                                pending.insert(row.capture_id, data.len());
                            }
                        }
                        data.push(flags);
                    }
                    Ok(())
                })?;
                if !pending.is_empty() {
                    writer.with_store(|s| {
                        s.each_archived_id(&site, |id| {
                            if let Some(at) = pending.remove(id) {
                                data[at] |= ARCHIVED;
                            }
                            !pending.is_empty()
                        })
                    })?;
                }
            }
            Ok(data)
        })
        .await?
    }

    pub(super) async fn serve_progress(
        &self,
        mut tx: SendStream,
        crawl: SavedCrawl,
        end: Option<i64>,
        number: u32,
    ) -> Result<()> {
        let bytes = self.progress(crawl, end, number, MAX_BYTES).await?;
        timeout(TRANSFER, tx.write_all(&bytes)).await??;
        tx.finish()?;
        timeout(HANDSHAKE, tx.stopped()).await??;
        Ok(())
    }

    async fn holder_progress(
        &self,
        id: EndpointId,
        crawl: &SavedCrawl,
        end: Option<i64>,
        number: u32,
    ) -> Result<Vec<u8>> {
        if id == self.endpoint.id() {
            return self.progress(crawl.clone(), end, number, MAX_BYTES).await;
        }
        let (_conn, mut rx) = self
            .begin(
                self.address(id).await,
                &Session::Progress(crawl.clone(), end, number),
            )
            .await?;
        let data = timeout(TRANSFER, rx.read_to_end(MAX_BYTES)).await??;
        ensure!(!data.is_empty() && (data.len() - 1).is_multiple_of(ROW));
        Ok(data)
    }

    pub(crate) async fn crawl_status(&self, key: &str) -> Result<CrawlStatus> {
        let (site, name) = key.split_once('/').context("use the printed SITE/NAME")?;
        ensure!(
            !site.is_empty()
                && !name.is_empty()
                && !name.contains('/')
                && !key.chars().any(char::is_control),
            "use the printed SITE/NAME"
        );

        let holders = self.keep.archivers(site);
        let indexes = self.keep.indexers(site);
        let (state, looked_up, saved, ended) = self.dispatch_coverage(site, name).await?;
        let dispatchers = self.keep.dispatchers(site).len();
        let lookup = format!("{looked_up} of {dispatchers} dispatchers answered about the crawl");
        let warning = match (saved, ended) {
            (1, _) => "; crawl not durable yet",
            (_, 1) => "; end note not durable yet",
            _ => "",
        };
        let dispatch_copies = format!(
            "crawl on {saved} of {dispatchers} dispatchers, latest end note on {ended} of {dispatchers}{warning}"
        );
        let mut result = CrawlStatus {
            site: site.into(),
            name: name.into(),
            pattern: None,
            from: None,
            limit: None,
            began: None,
            ended: None,
            updated: None,
            state: CrawlState::Unknown,
            partial: true,
            captures: 0,
            over_limit: None,
            awaiting_indexing: 0,
            ready_captures: 0,
            crawl_copies: saved as u64,
            end_note_copies: ended as u64,
            dispatchers: dispatchers as u64,
            dispatch_answered: looked_up as u64,
            archive_copies: 0,
            archive_fleets: 0,
            archivers: holders.len() as u64,
            archive_answered: 0,
            indexers: indexes.len() as u64,
            index_answered: 0,
            holders: Vec::new(),
            text: format!("crawl {key}: progress unknown; {lookup}"),
        };
        let Some(state) = state else {
            return Ok(result);
        };
        result.text = format!("crawl {key}: progress unknown; {dispatch_copies}; {lookup}");
        let crawl = &state.crawl;
        let note = state.end.as_ref();
        let end = note.map(|note| note.ended);
        result.pattern = Some(crawl.pattern.clone());
        result.from = Some(crawl.from.clone());
        result.limit = Some(crawl.limit);
        result.began = Some(crawl.began);
        result.ended = end;
        result.state = match note {
            None => CrawlState::StillCollecting,
            Some(note) if note.capped => CrawlState::LimitReached,
            Some(_) => CrawlState::Finished,
        };
        result.updated = Some(end.unwrap_or_else(|| state.checkpoint.clock.max(crawl.began)));
        let scope = if Pattern::parse(&crawl.pattern)?.single_site().as_deref() == Some(site) {
            ""
        } else {
            "; other sites not counted"
        };
        let Ok(count) = self.segment_count_to_read(site).await else {
            return Ok(result);
        };
        if count as usize > MAX_METADATA / size_of::<u32>() {
            result.text.push_str("; too many segments to inspect");
            return Ok(result);
        }
        let mut work = Vec::new();
        let mut positions = HashMap::new();
        for number in 0..count {
            let key = owc_ranking::segment_key(site, number);
            let archives = self.keep.archivers(&key);
            let indexes = self.keep.indexers(&key);
            for &id in archives
                .iter()
                .chain(indexes.iter().filter(|id| !archives.contains(id)))
            {
                let pos = *positions.entry(id).or_insert_with(|| {
                    work.push((id, Vec::new()));
                    work.len() - 1
                });
                work[pos]
                    .1
                    .push((number, archives.contains(&id), indexes.contains(&id)));
            }
        }
        let mut read = Coverage::default();
        let mut asked = 0;
        let mut expected = 0;
        let mut answered = 0;
        let mut indexed = 0;
        let mut incomplete = false;
        for (id, segments) in work {
            asked += usize::from(segments.iter().any(|p| p.1));
            expected += usize::from(segments.iter().any(|p| p.2));
            let mut totals = Holder::default();
            let fleet = self.fleets.fleet_id(id);
            for (number, archive, index) in segments {
                match self.holder_progress(id, crawl, end, number).await {
                    Ok(bytes) => read.include(&mut totals, &bytes, fleet, archive, index)?,
                    Err(error) => {
                        incomplete = true;
                        if error.is::<tokio::time::error::Elapsed>()
                            || error.is::<iroh::endpoint::ConnectError>()
                        {
                            break;
                        }
                    }
                }
            }
            answered += usize::from(totals.archive);
            indexed += usize::from(totals.index);
            if totals.archive || totals.index {
                read.record(id, totals);
            }
        }
        result.archivers = asked as u64;
        result.indexers = expected as u64;
        read.captures.retain(|_, capture| capture.holders > 0);
        let Coverage {
            captures,
            files,
            readiness,
            truncated,
        } = read;
        let segments = if count > 1 {
            format!("; {count} segments")
        } else {
            String::new()
        };
        let coverage = format!(
            "{lookup}; {answered} of {asked} archivers answered about captures; {indexed} of {expected} indexers answered{segments}{scope}"
        );
        result.archive_answered = answered as u64;
        result.index_answered = indexed as u64;
        result.holders = readiness;
        if answered == 0 {
            result.text = format!("crawl {key}: progress unknown; {dispatch_copies}; {coverage}");
            return Ok(result);
        }
        let copies = captures
            .values()
            .map(|capture| capture.holders)
            .min()
            .unwrap_or(0);
        let fleets = captures
            .values()
            .map(|capture| capture.fleets.len())
            .min()
            .unwrap_or(0);
        let behind = captures.values().filter(|capture| !capture.ready).count();
        let over = (captures.len() as u64).saturating_sub(crawl.limit);
        let partial = incomplete || looked_up < dispatchers || truncated || !scope.is_empty();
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
        result.partial = partial;
        result.captures = captures.len() as u64;
        result.over_limit = (!partial || over > 0).then_some(over);
        result.awaiting_indexing = behind as u64;
        result.ready_captures = result.captures - result.awaiting_indexing;
        result.archive_copies = copies as u64;
        result.archive_fleets = fleets as u64;
        let durable = if copies == 1 { ", not durable yet" } else { "" };
        let one_fleet = if captures
            .values()
            .any(|capture| capture.holders > 1 && capture.fleets.len() == 1)
        {
            ", some with every copy in one fleet"
        } else {
            ""
        };
        result.text = format!(
            "crawl {key}: {source}{}, {minimum}{} {unit}, {excess}, {behind} awaiting indexing in these files; \
             {dispatch_copies}; \
             captures on {copies} of {asked} archivers{durable}{one_fleet}; {coverage}; files read: {}",
            result.state,
            captures.len(),
            files.join("; ")
        );
        Ok(result)
    }
}
