use super::*;
use crate::running_peer::Ordering;
use iroh::endpoint::RecvStream;
use serde::{Deserialize, Serialize};
use std::{collections::VecDeque, sync::atomic::AtomicBool};
use tokio::{
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
    sync::Notify,
};

const CHUNK: usize = 256 << 10;
const TRANSFERS: usize = 8;
const HEADER: usize = 2048;
const READY: [u8; 1] = [1];
const YIELD: [u8; 1] = [2];

fn offers_storage(board: &[Offer<String>], id: EndpointId) -> bool {
    let id = id.to_string();
    board.iter().any(|peer| peer.storage > 0 && peer.id == id)
}

pub(super) struct Feed {
    id: EndpointId,
    announcements: Arc<Announcements>,
    active: AtomicBool,
    activated: Notify,
    sites: Mutex<Sites>,
    ready: Notify,
}

#[derive(Default)]
struct Sites {
    queue: VecDeque<(String, Change)>,
    attached: BTreeMap<String, State>,
}

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Queued,
    Sending,
    Changed,
}

struct Cursor {
    sealed: usize,
    open: Option<ArchiveChunk>,
}

impl Drop for Feed {
    fn drop(&mut self) {
        let sites = self.sites.get_mut().unwrap();
        for site in sites.attached.keys() {
            self.announcements.announce(site, true, Some(self.id));
        }
    }
}

impl Feed {
    fn new(id: EndpointId, keep: &Keep) -> Arc<Self> {
        Arc::new(Self {
            id,
            announcements: keep.announcements.clone(),
            active: AtomicBool::default(),
            activated: Notify::new(),
            sites: Mutex::default(),
            ready: Notify::new(),
        })
    }

    fn queue(&self, site: &str, change: Change) -> bool {
        let mut sites = self.sites.lock().unwrap();
        if change == Change::Sealed && !sites.attached.contains_key(site) {
            return false;
        }
        let state = sites.attached.entry(site.to_owned()).or_default();
        match state {
            State::Idle => {
                *state = State::Queued;
                sites.queue.push_back((site.to_owned(), change));
                self.ready.notify_one();
            }
            State::Sending => *state = State::Changed,
            _ => (),
        }
        true
    }
}

impl Keep {
    #[cfg(test)]
    pub(in crate::running_peer) fn connected_feed(&self, id: EndpointId) -> bool {
        self.links
            .lock()
            .unwrap()
            .get(&id)
            .and_then(Weak::upgrade)
            .is_some_and(|f| f.active.load(Ordering::Acquire))
    }

    pub(super) async fn queue_site(&self, id: EndpointId, site: &str, change: Change) -> bool {
        let feed = {
            let mut links = self.links.lock().unwrap();
            if let Some(feed) = links.get(&id).and_then(Weak::upgrade) {
                return feed.queue(site, change);
            }
            if change == Change::Sealed {
                return false;
            }
            links.retain(|_, link| link.strong_count() != 0);
            let feed = Feed::new(id, self);
            feed.queue(site, change);
            links.insert(id, Arc::downgrade(&feed));
            feed
        };
        let _ = self.dial.send((id, feed)).await;
        true
    }

    pub(in crate::running_peer) async fn dial_feeds(&self, peer: &RunningPeer) {
        let mut openings = self.openings.lock().unwrap().take().unwrap();
        let mut active = stream::FuturesUnordered::new();
        loop {
            tokio::select! {
                Some((id, feed)) = openings.recv() => active.push(async move {
                    if feed.active.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    let (conn, tx, mut rx) = peer.open_session(peer.address(id).await, &Session::Feed).await?;
                    let mut ready = [0];
                    timeout(HANDSHAKE, rx.read_exact(&mut ready)).await??;
                    if ready == YIELD {
                        ensure!(id < peer.endpoint.id());
                        drop((conn, tx, rx));
                        #[cfg(test)]
                        self.feed_yielded.notify_one();
                        if !feed.active.load(Ordering::Acquire) {
                            timeout(HANDSHAKE, feed.activated.notified()).await?;
                        }
                        return Ok(());
                    }
                    ensure!(ready == READY && !feed.active.swap(true, Ordering::AcqRel));
                    peer.run_feed(conn, tx, rx, feed).await
                }),
                Some(_) = active.next() => (),
            }
        }
    }
}

#[derive(Serialize, Deserialize)]
enum Frame {
    Site(String, Option<u64>, Hash, bool),
    Position(String, u64),
    Data(String, ArchiveChunk, u64, bool),
    Reply(Reply),
}

#[derive(Serialize, Deserialize)]
enum Reply {
    Ready(Option<ArchiveChunk>),
    Seal,
    More,
    Saved(ArchiveChunk, bool),
    Refused,
}

struct Turn {
    send: mpsc::Sender<(Frame, Vec<u8>)>,
    replies: mpsc::Receiver<Reply>,
}

type Turns = tokio::sync::Mutex<Turn>;

async fn exchange(turns: &Turns, frame: Frame, bytes: Vec<u8>) -> Result<Reply> {
    let wait = if matches!(frame, Frame::Site(..)) {
        TRANSFER
    } else {
        HANDSHAKE * 2
    };
    let mut turn = turns.lock().await;
    turn.send
        .send((frame, bytes))
        .await
        .map_err(|_| anyhow::anyhow!("feed closed"))?;
    timeout(wait, turn.replies.recv())
        .await
        .inspect_err(|_| turn.replies.close())?
        .context("feed closed")
}

impl RunningPeer {
    fn incoming_feed(&self, id: EndpointId) -> Result<Option<Arc<Feed>>> {
        let mut links = self.keep.links.lock().unwrap();
        links.retain(|_, link| link.strong_count() != 0);
        let feed = if let Some(feed) = links.get(&id).and_then(Weak::upgrade) {
            if id > self.endpoint.id() {
                return Ok(None);
            }
            ensure!(id != self.endpoint.id());
            feed
        } else {
            ensure!(offers_storage(&self.keep.view.borrow().board, id));
            let feed = Feed::new(id, &self.keep);
            links.insert(id, Arc::downgrade(&feed));
            feed
        };
        ensure!(!feed.active.swap(true, Ordering::AcqRel));
        feed.activated.notify_one();
        Ok(Some(feed))
    }

    pub(in crate::running_peer) async fn accept_feed(
        &self,
        conn: Connection,
        mut tx: SendStream,
        rx: RecvStream,
    ) -> Result<()> {
        let Some(feed) = self.incoming_feed(conn.remote_id())? else {
            tx.write_all(&YIELD).await?;
            tx.finish()?;
            let _ = timeout(HANDSHAKE, tx.stopped()).await;
            return Ok(());
        };
        #[cfg(test)]
        self.keep.feeds.fetch_add(1, Ordering::Relaxed);
        tx.write_all(&READY).await?;
        self.run_feed(conn, tx, rx, feed).await
    }

    async fn run_feed(
        &self,
        conn: Connection,
        mut tx: SendStream,
        mut rx: RecvStream,
        feed: Arc<Feed>,
    ) -> Result<()> {
        let id = conn.remote_id();
        let (send, mut outgoing) = mpsc::channel::<(Frame, Vec<u8>)>(1);
        let (reply, replies) = mpsc::channel(1);
        let turns = Turns::new(Turn {
            send: send.clone(),
            replies,
        });
        let write = async {
            while let Some((frame, bytes)) = outgoing.recv().await {
                let header = serde_json::to_vec(&frame)?;
                ensure!(header.len() <= HEADER);
                tx.write_all(&(header.len() as u16).to_le_bytes()).await?;
                tx.write_all(&header).await?;
                tx.write_all(&bytes).await?;
            }
            Ok::<_, anyhow::Error>(())
        };
        let read = async {
            let mut partial = BTreeMap::new();
            let mut copies = BTreeMap::new();
            loop {
                let mut length = [0; 2];
                rx.read_exact(&mut length).await?;
                let length = u16::from_le_bytes(length) as usize;
                ensure!(length <= HEADER && !self.fleets.removed(id));
                let mut header = vec![0; length];
                rx.read_exact(&mut header).await?;
                let result = match serde_json::from_slice(&header)? {
                    Frame::Reply(answer) => {
                        reply
                            .try_send(answer)
                            .map_err(|_| anyhow::anyhow!("unexpected feed reply"))?;
                        continue;
                    }
                    Frame::Site(site, file, hash, copying) => {
                        let result = self.attach_site(id, site.clone(), file, Some(hash)).await;
                        if copying
                            && matches!(result, Ok(Reply::Ready(None)))
                            && let Some(transfer) = self.copying_segment(&site)
                        {
                            ensure!(copies.len() < TRANSFERS);
                            copies.insert(site, transfer);
                        }
                        result
                    }
                    Frame::Position(site, file) => self.position(id, site, file).await,
                    Frame::Data(site, file, offset, sealed) => {
                        ensure!(
                            offset <= file.end
                                && (1..=MAX_FILE).contains(&file.end)
                                && file.id <= i64::MAX as u64
                        );
                        let mut bytes = vec![0; CHUNK.min((file.end - offset) as usize)];
                        rx.read_exact(&mut bytes).await?;
                        #[cfg(test)]
                        self.keep
                            .received
                            .fetch_add(bytes.len() as u64, Ordering::Relaxed);
                        let result = self
                            .receive_block(
                                id,
                                &site,
                                FeedBlock {
                                    file,
                                    offset,
                                    sealed,
                                    bytes,
                                },
                                &mut partial,
                            )
                            .await;
                        #[cfg(test)]
                        if matches!(result, Ok(Reply::More))
                            && let Some(done) = self.keep.break_after_chunk.lock().unwrap().take()
                        {
                            conn.close(0u32.into(), b"interrupted");
                            let _ = done.send(());
                            return Ok(());
                        }
                        if !matches!(result, Ok(Reply::More)) {
                            copies.remove(&site);
                        }
                        if result.is_err() {
                            partial.remove(&site);
                        }
                        result
                    }
                };
                send.send((Frame::Reply(result.unwrap_or(Reply::Refused)), Vec::new()))
                    .await
                    .map_err(|_| anyhow::anyhow!("feed closed"))?;
            }
        };
        tokio::select! {
            result = write => result,
            result = read => result,
            result = self.send_sites(id, &feed, &turns) => result,
            _ = conn.closed() => Ok(()),
            _ = reply.closed() => Ok(()),
            _ = self.requests.switched_off() => Ok(()),
        }
    }

    async fn send_sites(&self, id: EndpointId, feed: &Feed, turns: &Turns) -> Result<()> {
        let mut cursors = BTreeMap::new();
        let mut active = stream::FuturesUnordered::new();
        let mut view = self.keep.view.subscribe();
        loop {
            while active.len() < TRANSFERS {
                let (site, change) = {
                    let mut sites = feed.sites.lock().unwrap();
                    let Some((site, change)) = sites.queue.pop_front() else {
                        break;
                    };
                    let Some(state) = sites.attached.get_mut(&site) else {
                        continue;
                    };
                    *state = State::Sending;
                    (site, change)
                };
                let cursor = cursors.remove(&site);
                active.push(async move {
                    let result = self.send_site(id, &site, cursor, turns, change).await;
                    (site, result)
                });
            }
            tokio::select! {
                _ = feed.ready.notified(), if active.len() < TRANSFERS => (),
                Ok(()) = view.changed() => {
                    ensure!(offers_storage(&view.borrow().board, id));
                    let mut sites = feed.sites.lock().unwrap();
                    sites.attached.retain(|name, state| !matches!(state, State::Idle) || self.sends_to(id, name));
                    cursors.retain(|name, _| sites.attached.contains_key(name));
                }
                Some((site, result)) = active.next() => {
                    let mut sites = feed.sites.lock().unwrap();
                    let state = sites.attached.get_mut(&site).unwrap();
                    let changed = matches!(state, State::Changed);
                    if let Ok(Some(cursor)) = result {
                        cursors.insert(site.clone(), cursor);
                    } else if result.is_err() {
                        self.keep.announcements.announce(&site, true, Some(id));
                    }
                    if changed {
                        *state = State::Queued;
                        sites.queue.push_back((site, Change::Live));
                    } else if cursors.contains_key(&site) {
                        *state = State::Idle;
                    } else {
                        sites.attached.remove(&site);
                    }
                }
            }
        }
    }

    fn sends_to(&self, id: EndpointId, site: &str) -> bool {
        self.keep.view.borrow().sends(site, self.endpoint.id(), id)
            && !self.fleets.removed(id)
            && self.settings.read().is_ok()
    }

    async fn send_site(
        &self,
        id: EndpointId,
        site: &str,
        cursor: Option<Cursor>,
        turns: &Turns,
        change: Change,
    ) -> Result<Option<Cursor>> {
        ensure!(self.sends_to(id, site));
        let writer = self.archive_writer()?;
        let name = site.to_owned();
        let mut previous = cursor.as_ref().and_then(|c| c.open);
        let first = cursor.is_none();
        let count = cursor.map_or(0, |c| c.sealed);
        let (open, seal, hash, sealed) = blocking(move || {
            writer.with_store(|s| {
                let open = s.open_bytes(&name)?;
                let (seal, hash, sealed) = if first
                    || previous.map(|f| f.id) != open.as_ref().map(|(f, _)| f.id)
                    || open.is_none()
                {
                    let files = s.sealed_chunks(&name)?;
                    let seal =
                        previous.and_then(|old| files.iter().find(|f| f.id == old.id).copied());
                    (seal, inventory(&files), files.len())
                } else {
                    (None, inventory(&[]), count)
                };
                Ok::<_, io::Error>((open, seal, hash, sealed))
            })
        })
        .await??;
        let current = open.as_ref().map(|(f, _)| f.id);
        if first && current.is_none() {
            self.keep.offer_sealed(self, id, site).await?;
            return Ok(None);
        }
        if first {
            match exchange(
                turns,
                Frame::Site(site.into(), current, hash, change == Change::Copy),
                Vec::new(),
            )
            .await?
            {
                Reply::Ready(file) => previous = file,
                Reply::Seal => {
                    self.seal_for_holder(site, id, current).await?;
                    return Ok(None);
                }
                _ => anyhow::bail!("holder refused site"),
            }
        }
        if let Some(old) = previous.filter(|f| Some(f.id) != current) {
            let file = seal.context("missing seal")?;
            let input = tokio::fs::File::open(chunk(file).path(&self.dir)).await?;
            self.send_file(
                id,
                site,
                Transfer {
                    file,
                    input,
                    previous: Some(old),
                    attached: true,
                    sealed: true,
                },
                turns,
            )
            .await?;
            previous = None;
        }
        if !first && sealed > count + usize::from(seal.is_some()) {
            self.keep.offer_sealed(self, id, site).await?;
        }
        if let Some((file, input)) = open {
            if (first || previous != Some(file))
                && !self
                    .send_file(
                        id,
                        site,
                        Transfer {
                            file,
                            input: tokio::fs::File::from_std(input),
                            previous,
                            attached: !first,
                            sealed: false,
                        },
                        turns,
                    )
                    .await?
            {
                return Ok(None);
            }
            Ok(Some(Cursor {
                open: Some(file),
                sealed,
            }))
        } else {
            Ok(None)
        }
    }

    pub(super) async fn seal_for_holder(
        &self,
        site: &str,
        id: EndpointId,
        current: Option<u64>,
    ) -> Result<()> {
        let writer = self.archive_writer()?;
        let name = site.to_owned();
        let view = self.keep.view.subscribe();
        let own = self.endpoint.id();

        blocking(move || {
            let board = view.borrow();
            ensure!(board.all_archivers(&name).contains(&own));
            writer.with_store(|s| {
                if !s.following(&name) && s.open_chunk(&name).map(|f| f.id) == current {
                    s.seal_site(&name)?;
                }
                Ok::<_, anyhow::Error>(())
            })
        })
        .await??;
        self.keep.changed(site);
        self.keep.offer_sealed(self, id, site).await?;
        Ok(())
    }

    async fn send_file(
        &self,
        id: EndpointId,
        site: &str,
        transfer: Transfer,
        turns: &Turns,
    ) -> Result<bool> {
        let Transfer {
            file,
            mut input,
            previous,
            attached,
            sealed,
        } = transfer;
        let mut prefix = previous;
        if attached && self.keep.active_archivers(site, self.endpoint.id()).get(1) != Some(&id) {
            match exchange(turns, Frame::Position(site.into(), file.id), Vec::new()).await? {
                Reply::Ready(open) => prefix = open,
                Reply::Saved(saved, kept) if saved == file && sealed => {
                    self.delivered(site, id, file, sealed, kept).await?;
                    return Ok(true);
                }
                Reply::Saved(saved, _) if saved.id == file.id && !sealed => {
                    self.seal_for_holder(site, id, Some(file.id)).await?;
                    return Ok(false);
                }
                _ => anyhow::bail!("holder refused position"),
            }
        }
        if sealed
            && (prefix.is_some_and(|p| p.id == file.id && p.end > file.end)
                || self.archive_writer()?.with_store(|s| s.took_over(file))?)
        {
            self.keep.offer_sealed(self, id, site).await?;
            return Ok(true);
        }
        if let Some(saved) = prefix
            && (!attached || prefix != previous)
        {
            input = check_prefix(input, file, saved).await?;
        }
        let sending = if sealed {
            Some(self.in_use.send(chunk(file).hash).await)
        } else {
            None
        };
        let start = prefix.map_or(0, |f| f.end);
        ensure!(start <= file.end);
        input.seek(io::SeekFrom::Start(start)).await?;
        let mut offset = start;
        loop {
            ensure!(self.sends_to(id, site));
            let mut bytes = vec![0; CHUNK.min((file.end - offset) as usize)];
            input.read_exact(&mut bytes).await?;
            let frame = Frame::Data(site.into(), file, offset, sealed);
            offset += bytes.len() as u64;
            let reply = exchange(turns, frame, bytes).await?;
            if matches!(reply, Reply::Seal) && !sealed {
                self.seal_for_holder(site, id, Some(file.id)).await?;
                return Ok(false);
            }
            if offset == file.end {
                let Reply::Saved(saved, kept) = reply else {
                    anyhow::bail!("holder refused file");
                };
                ensure!(saved == file);
                drop(sending);
                self.delivered(site, id, file, sealed, kept).await?;
                return Ok(true);
            }
            ensure!(matches!(reply, Reply::More));
        }
    }

    async fn delivered(
        &self,
        site: &str,
        id: EndpointId,
        file: ArchiveChunk,
        sealed: bool,
        kept: bool,
    ) -> Result<()> {
        self.saved(site, id, file, kept).await?;
        if sealed && kept {
            self.keep
                .note_sealed_confirmed(site, id, [chunk(file).hash]);
        }
        if sealed && !self.keep.archives_for(site, self.endpoint.id()) {
            let writer = self.archive_writer()?;
            self.keep.forwarded(&writer, site, id, &[file]);
        }
        Ok(())
    }
}

struct Transfer {
    file: ArchiveChunk,
    input: tokio::fs::File,
    previous: Option<ArchiveChunk>,
    attached: bool,
    sealed: bool,
}

struct FeedBlock {
    file: ArchiveChunk,
    offset: u64,
    sealed: bool,
    bytes: Vec<u8>,
}

struct Partial {
    file: ArchiveChunk,
    start: u64,
    offset: u64,
    sealed: bool,
    temp: tokio::fs::File,
    space: Reservation,
}

impl RunningPeer {
    fn receives_from(&self, id: EndpointId, site: &str) -> bool {
        self.keep.view.borrow().sends(site, id, self.endpoint.id())
            && self.fleets.fleet_id(id).is_some()
            && !self.fleets.removed(id)
    }

    fn keeps(&self, site: &str) -> Result<bool> {
        let archives = self.keep.archives_for(site, self.endpoint.id());
        Ok(archives && !self.archive_writer()?.with_store(|s| s.transient(site)))
    }

    async fn position(&self, id: EndpointId, site: String, file: u64) -> Result<Reply> {
        ensure!(self.receives_from(id, &site));
        let archives = self.keep.archives_for(&site, self.endpoint.id());
        let writer = self.archive_writer()?;
        blocking(move || {
            writer.with_store(|s| {
                let open = s.open_chunk(&site);
                if open.is_none_or(|f| f.id != file)
                    && let Some(seal) = inputs(s, &site, !s.transient(&site))?
                        .into_iter()
                        .find(|f| f.id == file)
                {
                    return Ok(Reply::Saved(seal, archives && !s.transient(&site)));
                }
                Ok(Reply::Ready(open))
            })
        })
        .await?
    }

    async fn attach_site(
        &self,
        id: EndpointId,
        site: String,
        file: Option<u64>,
        hash: Option<Hash>,
    ) -> Result<Reply> {
        #[cfg(test)]
        self.keep.offers.fetch_add(1, Ordering::Relaxed);
        if !self.receives_from(id, &site) && self.network_view().catching_up {
            let mut view = self.keep.view.subscribe();
            drop(
                timeout(
                    HANDSHAKE,
                    view.wait_for(|board| board.sends(&site, id, self.endpoint.id())),
                )
                .await??,
            );
        }
        ensure!(self.receives_from(id, &site));

        let writer = self.archive_writer()?;
        let name = site.clone();
        let (previous, known, recovered) = blocking(move || {
            writer.with_store(|s| {
                let open = s.open_chunk(&name);
                let mut sealed = s.sealed_chunks(&name)?;
                let known = inventory(&sealed);
                let mut recovered = None;
                if open.is_none()
                    && file.is_some()
                    && let Some(old) = sealed.pop()
                    && Some(old.id) != file
                    && (hash == Some(inventory(&[])) || hash == Some(inventory(&sealed)))
                    && s.recovered_seal(old)?
                {
                    recovered = Some(old);
                }
                Ok::<_, io::Error>((open, known, recovered))
            })
        })
        .await??;
        if previous.is_some_and(|f| Some(f.id) != file) {
            self.follow(&site, id, true).await?;
        }
        if self.keep.archives_for(&site, self.endpoint.id())
            && let Some(old) = recovered.or(previous)
            && Some(old.id) != file
            && (recovered.is_some()
                || self.archive_writer()?.with_store(|s| {
                    s.open_chunk(&site) == previous && (s.following(&site) || file.is_some())
                }))
        {
            ensure!(
                self.take_seal(
                    &site,
                    id,
                    old,
                    ArchiveChunk {
                        id: old.id,
                        end: 0,
                        hash: *blake3::hash(&[]).as_bytes(),
                    },
                )
                .await?,
                "another holder has confirmed more of this file"
            );
        }
        if previous.is_some_and(|f| Some(f.id) != file) {
            let writer = self.archive_writer()?;
            let name = site.clone();
            let view = self.keep.view.subscribe();
            let own = self.endpoint.id();
            blocking(move || {
                let board = view.borrow();
                ensure!(board.sends(&name, id, own));
                writer.with_store(|s| {
                    if s.open_chunk(&name) == previous {
                        s.seal_site(&name)?;
                    }
                    Ok::<_, anyhow::Error>(())
                })
            })
            .await??;
            self.keep.changed(&site);
        }
        if hash.is_some_and(|h| h != known)
            && previous.is_none_or(|f| Some(f.id) != file)
            && !self.follow(&site, id, false).await?
            && self.keep.archives_for(&site, self.endpoint.id())
        {
            let _ = self.keep.offer_sealed(self, id, &site).await;
        }
        let writer = self.archive_writer()?;
        blocking(move || {
            writer.with_store(|s| {
                if s.sealed_chunks(&site)?.iter().any(|f| Some(f.id) == file) {
                    return Ok(Reply::Seal);
                }
                Ok(Reply::Ready(s.open_chunk(&site)))
            })
        })
        .await?
    }

    async fn receive_block(
        &self,
        id: EndpointId,
        site: &str,
        block: FeedBlock,
        partial: &mut BTreeMap<String, Partial>,
    ) -> Result<Reply> {
        ensure!(self.receives_from(id, site));
        let FeedBlock {
            file,
            offset,
            sealed,
            mut bytes,
        } = block;
        let end = offset + bytes.len() as u64;
        if offset != 0
            && !partial.contains_key(site)
            && !self.archive_writer()?.with_store(|s| {
                s.open_chunk(site)
                    .is_some_and(|f| f.id == file.id && f.end == offset)
            })
        {
            return self.attach_site(id, site.into(), Some(file.id), None).await;
        }
        if bytes.is_empty() && !sealed {
            ensure!(
                !partial.contains_key(site)
                    && self
                        .archive_writer()?
                        .with_store(|s| s.open_chunk(site) == Some(file))
            );
            return Ok(Reply::Saved(file, self.keeps(site)?));
        }
        let (offset, space, mut staged) = if let Some(mut part) = partial.remove(site) {
            ensure!(part.file == file && part.offset == offset && part.sealed == sealed);
            part.temp.write_all(&bytes).await?;
            if end < file.end {
                part.offset = end;
                partial.insert(site.into(), part);
                return Ok(Reply::More);
            }
            (part.start, part.space, Some(part.temp))
        } else {
            let length = file.end - offset;
            let indexing = !self.keep.archives_for(site, self.endpoint.id());
            let needed = length * (1 + u64::from(end < file.end) + u64::from(indexing))
                + owc_store::fingerprint::INPUT_BYTES;
            ensure!(self.admits(needed));
            let space = self.reserve(needed)?;
            if end < file.end {
                ensure!(partial.len() < TRANSFERS);
                let mut temp = tokio::fs::File::from_std(tempfile::tempfile_in(&self.dir)?);
                temp.write_all(&bytes).await?;
                partial.insert(
                    site.into(),
                    Partial {
                        file,
                        start: offset,
                        offset: end,
                        sealed,
                        temp,
                        space,
                    },
                );
                return Ok(Reply::More);
            }
            (offset, space, None)
        };
        let length = file.end - offset;
        let permit = self
            .live_bytes
            .clone()
            .acquire_many_owned(length.min(crate::running_peer::LIVE_BYTES as u64) as u32)
            .await?;
        if let Some(input) = staged.as_mut() {
            input.seek(io::SeekFrom::Start(0)).await?;
            bytes.resize(length as usize, 0);
            input.read_exact(&mut bytes).await?;
        }
        drop(staged);
        ensure!(space.fits_capture(&self.settings) && !self.fleets.removed(id));
        let writer = self.archive_writer()?;
        let view = self.keep.view.subscribe();
        let own = self.endpoint.id();
        let name = site.to_owned();
        let announcements = self.keep.announcements.clone();
        let displaced = blocking(move || {
            let _permit = permit;
            let board = view.borrow();
            ensure!(board.sends(&name, id, own));
            let kept = writer.with_store(|s| {
                let archive = board.archives_for(&name, own)
                    || (!board.indexes(&name).contains(&own)
                        && super::downstream(&board.all_archivers(&name), id, own));
                if sealed
                    && offset == 0
                    && !bytes.is_empty()
                    && s.open_chunk(&name).is_none()
                    && !s.is_broken()
                    && bytes.len() as u64 == file.end
                    && blake3::hash(&bytes).as_bytes() == &file.hash
                {
                    s.select_storage(&name, archive)?;
                    if holds(s, &name, archive, file.hash)? {
                        return Ok::<_, anyhow::Error>(false);
                    }
                }
                if !bytes.is_empty() {
                    s.select_storage(&name, archive)?;
                    s.follow(&name, file, offset, &bytes)?;
                }
                ensure!(s.open_chunk(&name) == Some(file) && s.following(&name));
                if sealed {
                    s.seal_followed(&name, file)?;
                }
                Ok(true)
            })?;
            if kept {
                space.commit(length);
                announcements.committed(&name, !sealed);
            }
            Ok::<_, anyhow::Error>(kept && !holders(&board, &name).contains(&own))
        })
        .await??;
        if sealed {
            self.keep
                .note_sealed_confirmed(site, id, [chunk(file).hash]);
        }
        if displaced {
            self.keep.mark_displaced();
            self.report_changed.notify_one();
        }
        Ok(Reply::Saved(file, self.keeps(site)?))
    }
}
