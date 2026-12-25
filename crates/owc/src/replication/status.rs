use super::{
    Replication,
    protocol::{HANDSHAKE, MAX_METADATA, blocking},
};
use crate::format::{collected, ended_elsewhere};
use anyhow::{Context, Result, ensure};
use iroh::{
    EndpointId,
    endpoint::{RecvStream, SendStream},
};
use owc_control::{CrawlState, CrawlStatus, HolderJob, HolderReadiness};
use owc_store::{ReadView, Segment};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::OwnedSemaphorePermit,
    time::timeout,
};

pub(super) const PROGRESS: u8 = 3;
const INDEX_ERROR: u8 = 1;
const READY: u8 = 1;
const ARCHIVED: u8 = 2;
const ID: usize = 32;
pub(super) const BATCH: usize = 1 << 16;
#[cfg(not(test))]
const RECEIVE: Duration = Duration::from_secs(60);
#[cfg(test)]
const RECEIVE: Duration = Duration::from_secs(2);

#[derive(Default)]
struct Capture {
    holders: usize,
    fleets: BTreeSet<EndpointId>,
    ready: bool,
}

#[derive(Default)]
struct Coverage {
    captures: HashMap<[u8; 32], Capture>,
    files: Vec<String>,
    readiness: Vec<HolderReadiness>,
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

#[derive(Debug)]
pub(super) struct Unreachable;

impl std::fmt::Display for Unreachable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("holder did not answer")
    }
}

impl std::error::Error for Unreachable {}

pub(super) fn checked(reply: Vec<u8>, asked: usize) -> Result<Vec<u8>> {
    ensure!(
        reply.len() == asked + 1
            && reply[0] & !INDEX_ERROR == 0
            && reply[1..]
                .iter()
                .all(|flags| flags & !(READY | ARCHIVED) == 0),
        "malformed crawl status reply"
    );
    Ok(reply)
}

impl Coverage {
    fn include(
        &mut self,
        totals: &mut Holder,
        ids: &[[u8; ID]],
        bytes: &[u8],
        fleet: Option<EndpointId>,
        archive: bool,
        index: bool,
    ) {
        totals.flags |= bytes[0];
        totals.separate |= archive != index;
        totals.archive |= archive;
        totals.index |= index;
        for (id, &flags) in ids.iter().zip(&bytes[1..]) {
            let capture = self.captures.entry(*id).or_default();
            totals.separate |= archive && flags == READY;
            if archive && flags & ARCHIVED != 0 {
                totals.archived += 1;
                capture.holders += 1;
                capture.fleets.extend(fleet);
            }
            if index && flags & READY != 0 {
                totals.indexed += 1;
                capture.ready = true;
            }
        }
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
    fn inspection(&self) -> Result<OwnedSemaphorePermit> {
        self.settings.read()?;
        Ok(self.inspections.clone().try_acquire_owned()?)
    }

    async fn progress(
        &self,
        key: &str,
        ids: Vec<[u8; ID]>,
        permit: OwnedSemaphorePermit,
    ) -> Result<Vec<u8>> {
        let (root, number) =
            owc_ranking::split_segment_key(key).context("invalid segment in crawl status")?;
        if number > 0 {
            ensure!(number < self.segment_count_to_read(root).await?);
        }
        let writer = self.archive_writer()?;
        let dir = self.dir.clone();
        let own = self.endpoint.id();
        let index = self.keep.indexers(key).contains(&own);
        let archive = self.keep.archivers(key).contains(&own);
        let available = matches!(self.can_answer(vec![key.into()]), super::Reply::Available(names) if !names.is_empty());
        ensure!(index || archive);
        let segment = Segment::from_key(key);
        let key = key.to_owned();
        blocking(move || {
            let _permit = permit;
            let guard = writer.readers().enter();
            let mut data = vec![0; ids.len() + 1];
            data[0] = u8::from(!available || writer.readers().check_rows().is_err());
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
                let asked: HashMap<_, _> = ids.iter().zip(1..).collect();
                let mut pending = HashMap::new();
                snapshot.each_record(|row| {
                    if let Some(&at) = asked.get(&row.capture_id) {
                        if row.sequence <= ready {
                            data[at] |= READY;
                        }
                        if archive {
                            if row.archived {
                                data[at] |= ARCHIVED;
                            } else {
                                pending.insert(row.capture_id, at);
                            }
                        }
                    }
                    Ok(())
                })?;
                if !pending.is_empty() {
                    writer.with_store(|s| {
                        s.each_archived_id(&key, |id| {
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
        rx: &mut RecvStream,
        tx: &mut SendStream,
    ) -> Result<()> {
        let key = timeout(HANDSHAKE, async {
            let version = self.requests.version();
            let mut prefix = vec![0; version.len()];
            rx.read_exact(&mut prefix).await?;
            ensure!(prefix == version, "peer on another version");
            let length = rx.read_u32_le().await? as usize;
            ensure!(length <= MAX_METADATA);
            let mut key = vec![0; length];
            rx.read_exact(&mut key).await?;
            anyhow::Ok(String::from_utf8(key)?)
        })
        .await??;
        let permit = self.inspection()?;
        let bytes = timeout(RECEIVE, rx.read_to_end(BATCH * ID)).await??;
        let (ids, rest) = bytes.as_chunks::<ID>();
        ensure!(rest.is_empty());
        let reply = self.progress(&key, ids.to_vec(), permit).await?;
        timeout(RECEIVE, tx.write_all(&reply)).await??;
        tx.finish()?;
        timeout(HANDSHAKE, tx.stopped()).await??;
        Ok(())
    }

    async fn ask_progress(&self, id: EndpointId, key: &str, ids: &[[u8; ID]]) -> Result<Vec<u8>> {
        if id == self.endpoint.id() {
            return self.progress(key, ids.to_vec(), self.inspection()?).await;
        }
        let opened = timeout(HANDSHAKE, self.frontier_stream(self.address(id).await)).await;
        let Ok(Ok((_conn, mut tx, mut rx))) = opened else {
            return Err(Unreachable.into());
        };
        timeout(RECEIVE, async {
            tx.write_all(&[PROGRESS]).await?;
            tx.write_all(self.requests.version()).await?;
            tx.write_u32_le(key.len() as u32).await?;
            tx.write_all(key.as_bytes()).await?;
            tx.write_all(ids.as_flattened()).await?;
            tx.finish()?;
            anyhow::Ok(())
        })
        .await
        .map_err(|_| Unreachable)??;
        let reply = timeout(RECEIVE, rx.read_to_end(ids.len() + 1))
            .await
            .map_err(|_| Unreachable)??;
        checked(reply, ids.len())
    }

    pub(super) async fn holder_progress(
        &self,
        id: EndpointId,
        key: &str,
        ids: &[[u8; ID]],
    ) -> Result<Vec<u8>> {
        let mut answer = vec![0];
        let mut rest = ids;
        loop {
            let (batch, later) = rest.split_at(rest.len().min(BATCH));
            let reply = self.ask_progress(id, key, batch).await?;
            answer[0] |= reply[0];
            answer.extend_from_slice(&reply[1..]);
            rest = later;
            if rest.is_empty() {
                return Ok(answer);
            }
        }
    }

    pub(super) async fn index_progress(
        &self,
        id: EndpointId,
        key: &str,
        ids: &[[u8; ID]],
    ) -> Result<u64> {
        let bytes = self.holder_progress(id, key, ids).await?;
        ensure!(bytes[0] == 0);
        Ok(bytes[1..]
            .iter()
            .filter(|flags| **flags & READY != 0)
            .count() as u64)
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
            places: 0,
            redirects: 0,
            flagged: 0,
            moved: None,
            lost: false,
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
        let tally = state.checkpoint.tally();
        result.captures = tally.captured;
        result.awaiting_indexing = tally.captured;
        result.places = tally.matched;
        result.redirects = tally.redirects;
        result.flagged = tally.flagged;
        result.moved = tally.moved.as_ref().map(ToString::to_string);
        result.lost = tally.lost;
        let mut listed = BTreeMap::from([(site.to_owned(), Vec::new())]);
        let mut read = Coverage::default();
        for (address, id) in &state.checkpoint.visited {
            if let Some(id) = id {
                let site = owc_fetcher::site(&address.parse()?).context("capture has no site")?;
                read.captures.insert(*id.as_bytes(), Capture::default());
                listed
                    .entry(site)
                    .or_default()
                    .push((address, *id.as_bytes()));
            }
        }
        let mut incomplete = false;
        let mut segments = 0;
        let mut asked = HashSet::new();
        let mut expected = HashSet::new();
        let mut unreachable = HashSet::new();
        let mut order = Vec::new();
        let mut replies = HashMap::<_, Holder>::new();
        for (site, captures) in listed {
            let Ok(count) = self.segment_count_to_read(&site).await else {
                incomplete = true;
                continue;
            };
            segments += u64::from(count);
            let mut parts = BTreeMap::<u32, Vec<_>>::new();
            if captures.is_empty() {
                parts.insert(0, Vec::new());
            }
            for (address, id) in captures {
                parts
                    .entry(owc_ranking::segment_of_address(address, count))
                    .or_default()
                    .push(id);
            }
            for (number, ids) in parts {
                let key = owc_ranking::segment_key(&site, number);
                let archives = self.keep.archivers(&key);
                let indexes = self.keep.indexers(&key);
                asked.extend(archives.iter().copied());
                expected.extend(indexes.iter().copied());
                for &id in archives
                    .iter()
                    .chain(indexes.iter().filter(|id| !archives.contains(id)))
                {
                    if unreachable.contains(&id) {
                        continue;
                    }
                    match self.holder_progress(id, &key, &ids).await {
                        Ok(bytes) => {
                            let totals = replies.entry(id).or_insert_with(|| {
                                order.push(id);
                                Holder::default()
                            });
                            let fleet = self.fleets.fleet_id(id);
                            let (archive, index) = (archives.contains(&id), indexes.contains(&id));
                            read.include(totals, &ids, &bytes, fleet, archive, index);
                        }
                        Err(error) => {
                            incomplete = true;
                            if error.is::<Unreachable>() {
                                unreachable.insert(id);
                            }
                        }
                    }
                }
            }
        }
        if asked.is_empty() {
            return Ok(result);
        }
        let (asked, expected) = (asked.len(), expected.len());
        let answered = replies.values().filter(|totals| totals.archive).count();
        let indexed = replies.values().filter(|totals| totals.index).count();
        for id in order {
            read.record(id, replies.remove(&id).unwrap_or_default());
        }
        result.archivers = asked as u64;
        result.indexers = expected as u64;
        let Coverage {
            captures,
            files,
            readiness,
        } = read;
        let segments = if segments > 1 {
            format!("; {segments} segments")
        } else {
            String::new()
        };
        let coverage = format!(
            "{lookup}; {answered} of {asked} archivers answered about captures; {indexed} of {expected} indexers answered{segments}"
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
        let missing = captures.values().filter(|c| c.holders == 0).count();
        let partial = incomplete || looked_up < dispatchers;
        let source = if partial { "partial: " } else { "" };
        let unit = if captures.len() == 1 {
            "capture"
        } else {
            "captures"
        };
        let missing = match missing {
            0 => String::new(),
            n => format!(", {n} not confirmed by an archiver"),
        };
        result.partial = partial;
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
            "crawl {key}: {source}{}, {}{}; \
             {} {unit}, {behind} awaiting indexing in these files{missing}; \
             {dispatch_copies}; \
             captures on {copies} of {asked} archivers{durable}{one_fleet}; {coverage}; files read: {}",
            result.state,
            collected(result.captures, result.redirects, result.flagged),
            ended_elsewhere(result.moved.as_deref(), result.lost),
            captures.len(),
            files.join("; ")
        );
        Ok(result)
    }
}
