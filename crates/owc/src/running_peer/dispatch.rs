mod store;
mod transfer;
use super::{Hash, Reply, Request, RunningPeer, dispatcher::Running};
use anyhow::{Context, Result, ensure};
use iroh::{EndpointId, Signature};
use owc_crawl::frontier::Tally;
use owc_ranking::{Job, Purpose};
use owc_store::{EndNote, SavedCrawl};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};
pub(super) use store::Store;
pub(super) use transfer::SNAPSHOT;
use url::Url;

const FIRST_RETRY: Duration = Duration::from_secs(3);
const ROUND: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
pub(super) enum Activity {
    #[default]
    Idle,
    Collecting,
    Waiting(owc_crawl::Waiting),
}

impl Activity {
    fn priority(self) -> u8 {
        use owc_crawl::Waiting;
        match self {
            Self::Idle => 0,
            Self::Waiting(Waiting::Dispatcher) => 1,
            Self::Waiting(Waiting::Fetcher) => 2,
            Self::Waiting(Waiting::Memory { .. }) => 3,
            Self::Waiting(Waiting::DamagedFile) => 4,
            Self::Collecting => 5,
        }
    }
}

#[derive(Debug)]
struct DamagedCheckpoint;

impl std::fmt::Display for DamagedCheckpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("damaged crawl checkpoint")
    }
}

impl std::error::Error for DamagedCheckpoint {}

#[derive(Debug)]
pub(super) struct RankingChanged;

impl std::fmt::Display for RankingChanged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("dispatcher ranking changed")
    }
}

impl std::error::Error for RankingChanged {}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Pending {
    pub linked: Url,
    pub jump: bool,
    pub keep: bool,
    pub follows: Option<Hash>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub redirects: u8,
    #[serde(default, skip_serializing_if = "is_default")]
    pub start: bool,
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub(super) enum Kept {
    First(Hash),
    Later(Hash, u32),
}

impl Kept {
    pub fn new(id: Hash, segment: u32) -> Self {
        match segment {
            0 => Self::First(id),
            _ => Self::Later(id, segment),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Checkpoint {
    pub visited: BTreeMap<String, Option<Kept>>,
    pub matched: u64,
    pub pending: Vec<Pending>,
    pub clock: i64,
    pub next_at: i64,
    pub interval_micros: u64,
    pub recent: Vec<Duration>,
    pub releases: Vec<i64>,
    pub capped: bool,
    #[serde(default, skip_serializing_if = "is_default")]
    pub redirects: u64,
    #[serde(default, skip_serializing_if = "is_default")]
    pub flagged: u64,
    #[serde(default, skip_serializing_if = "is_default")]
    pub moved: Option<Url>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub lost: bool,
}

fn written(address: &str) -> usize {
    let escaped = address.bytes().filter(|b| matches!(b, b'"' | b'\\'));
    address.len() + escaped.count()
}

impl Checkpoint {
    pub fn size(&self) -> usize {
        let visited = self.visited.iter().map(|(address, kept)| {
            written(address)
                + if matches!(kept, Some(Kept::Later(..))) {
                    85
                } else {
                    72
                }
        });
        let pending = self.pending.iter();
        let pending = pending.map(|p| written(p.linked.as_str()) + 160);
        visited.chain(pending).sum()
    }

    pub fn tally(&self) -> Tally {
        Tally {
            matched: self.matched,
            captured: self.visited.values().flatten().count() as u64,
            redirects: self.redirects,
            flagged: self.flagged,
            capped: self.capped,
            moved: self.moved.clone(),
            lost: self.lost,
        }
    }

    pub fn count(&mut self, tally: &Tally) {
        self.matched = tally.matched;
        self.redirects = tally.redirects;
        self.flagged = tally.flagged;
        self.capped = tally.capped;
        self.moved.clone_from(&tally.moved);
        self.lost = tally.lost;
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Crawl {
    pub author: EndpointId,
    signature: Option<Signature>,
    revision: u64,
    #[serde(rename = "want")]
    pub crawl: SavedCrawl,
    pub checkpoint: Checkpoint,
    pub end: Option<EndNote>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    seen: BTreeMap<EndpointId, u64>,
}

impl RunningPeer {
    pub(super) fn new_dispatch(&self, crawl: SavedCrawl) -> Crawl {
        Crawl {
            author: self.endpoint.id(),
            signature: None,
            revision: 0,
            crawl,
            checkpoint: Default::default(),
            end: None,
            seen: BTreeMap::new(),
        }
    }
}

impl Crawl {
    fn message(&self, network: [u8; 32]) -> Result<Vec<u8>> {
        if self.seen.is_empty() {
            Ok(serde_json::to_vec(&(
                "owc:dispatch:1",
                network,
                self.author,
                &self.crawl,
                self.revision,
                &self.checkpoint,
                &self.end,
            ))?)
        } else {
            Ok(serde_json::to_vec(&(
                "owc:dispatch:1",
                network,
                self.author,
                &self.crawl,
                self.revision,
                &self.checkpoint,
                &self.end,
                &self.seen,
            ))?)
        }
    }

    fn priority(&self, ranks: &[EndpointId]) -> (bool, u64) {
        (ranks.contains(&self.author), self.revision)
    }

    fn continues(&self, old: &Self) -> bool {
        self.crawl == old.crawl
            && self.revision > old.revision
            && self
                .seen
                .get(&old.author)
                .is_some_and(|&revision| revision >= old.revision)
    }

    fn supersedes(&self, old: &Self, ranks: &[EndpointId]) -> bool {
        if self.crawl != old.crawl {
            return false;
        }
        if self.continues(old) {
            return old.end.is_none();
        }
        if old.continues(self) {
            return false;
        }
        let next = self.priority(ranks);
        let previous = old.priority(ranks);
        next > previous && (old.end.is_none() || next.0 != previous.0)
    }

    fn wins_over(&self, other: &Self, ranks: &[EndpointId]) -> bool {
        self.supersedes(other, ranks)
            || (!other.supersedes(self, ranks) && self.priority(ranks) > other.priority(ranks))
    }

    fn validate(&self) -> Result<String> {
        let site = self.crawl.site()?;
        ensure!(!self.crawl.name.contains('/') && self.crawl.limit <= owc_crawl::CEILING);
        owc_crawl::Pattern::parse(&self.crawl.pattern)?;
        ensure!(self.checkpoint.matched <= self.crawl.limit);
        ensure!(
            self.seen.len() <= super::reports::LIMIT
                && self
                    .seen
                    .values()
                    .all(|&revision| revision > 0 && revision < self.revision)
        );
        if let Some(end) = &self.end {
            ensure!(
                end.site == site
                    && end.name == self.crawl.name
                    && end.began == self.crawl.began
                    && end.ended >= end.began
            );
        }
        Ok(site)
    }
    pub(super) fn footprint(&self) -> Result<(u64, Hash)> {
        let mut hash = blake3::Hasher::new();
        let mut writer = std::io::BufWriter::new(&mut hash);
        serde_json::to_writer(&mut writer, self)?;
        writer.into_inner().map_err(|e| e.into_error())?;
        Ok((hash.count(), hash.finalize().into()))
    }
}

#[derive(Serialize, Deserialize)]
pub(super) enum Message {
    Head(String, String),
    Running(String, String),
    Available(String, u64),
}

impl RunningPeer {
    async fn dispatch_request(&self, id: EndpointId, msg: Message) -> Result<Reply> {
        self.ask(self.address(id).await, Request::Dispatch(Box::new(msg)))
            .await
    }

    pub(super) async fn receive_dispatch(&self, message: Message) -> Result<Reply> {
        self.settings.read()?;
        match message {
            Message::Available(site, bytes) => Ok(
                if self.renders_pages()
                    && self
                        .keep
                        .all_dispatchers(&site)
                        .contains(&self.endpoint.id())
                    && self.admits(bytes)
                {
                    Reply::Ready
                } else {
                    Reply::Refused
                },
            ),
            Message::Running(site, name) => Ok(
                if self
                    .dispatch
                    .active
                    .lock()
                    .unwrap()
                    .contains_key(&(site, name))
                {
                    Reply::Busy
                } else {
                    Reply::Ready
                },
            ),
            Message::Head(site, name) => {
                ensure!(
                    self.keep
                        .all_dispatchers(&site)
                        .contains(&self.endpoint.id())
                );
                Ok(match self.local_dispatch(&site, &name).await? {
                    Some(state) => {
                        Reply::DispatchHead(state.author, state.revision, state.footprint()?.1)
                    }
                    None => Reply::Missing,
                })
            }
        }
    }

    async fn dispatch_running(&self, id: EndpointId, site: &str, name: &str) -> bool {
        matches!(
            self.dispatch_request(id, Message::Running(site.into(), name.into()))
                .await,
            Ok(Reply::Busy)
        )
    }

    async fn dispatch_head(&self, id: EndpointId, site: &str, name: &str) -> Result<Reply> {
        self.dispatch_request(id, Message::Head(site.into(), name.into()))
            .await
    }

    async fn accept_dispatch(
        &self,
        peer: EndpointId,
        state: Crawl,
        staged: store::Staged,
    ) -> Result<Reply> {
        let site = state.validate()?;
        let name = &state.crawl.name;
        let own = self.endpoint.id();
        let board = self.keep.board();
        let planned = board.dispatchers(&site);
        let all = board.all_dispatchers(&site);
        ensure!(all.contains(&own));
        let active = board.active_dispatchers(&site, own);
        let priority_ranks = if planned.contains(&own) {
            &planned
        } else {
            &active
        };
        let displaced = !priority_ranks.contains(&state.author);
        let handback = displaced || !priority_ranks.contains(&peer);
        if displaced && self.local_dispatch(&site, name).await?.is_none() {
            for &id in priority_ranks.iter().take_while(|&&id| id != own) {
                if let Ok(Reply::DispatchHead(author, ..)) =
                    self.dispatch_head(id, &site, name).await
                    && priority_ranks.contains(&author)
                    && let Ok(Some((higher, file))) = self.read_snapshot(id, &site, name).await
                    && priority_ranks.contains(&higher.author)
                    && !state.continues(&higher)
                {
                    drop(staged);
                    self.install_dispatch(higher, file, &all, priority_ranks, handback)
                        .await?;
                    return Ok(Reply::Stale);
                }
            }
        }
        self.install_dispatch(state, staged, &all, priority_ranks, handback)
            .await
    }

    async fn install_dispatch(
        &self,
        state: Crawl,
        staged: store::Staged,
        all: &[EndpointId],
        priority_ranks: &[EndpointId],
        handback: bool,
    ) -> Result<Reply> {
        let site = state.crawl.site()?;
        let name = &state.crawl.name;
        let lock = self.dispatch_lock(&site, name).await;
        if let Some(old) = self.local_dispatch(&site, name).await? {
            if old == state {
                return Ok(Reply::Saved);
            }
            let relay_of_other_planned =
                handback && state.author != old.author && priority_ranks.contains(&state.author);
            if relay_of_other_planned
                || (!state.continues(&old)
                    && ((handback && state.author != old.author)
                        || !state.supersedes(&old, priority_ranks)))
            {
                return Ok(Reply::Stale);
            }
        }
        self.publish_dispatch(&state, lock, all, staged).await?;
        Ok(Reply::Saved)
    }

    pub(super) async fn dispatch_job(
        &self,
        site: &str,
        bytes: u64,
    ) -> Result<(Vec<EndpointId>, Vec<EndpointId>)> {
        ensure!(self.renders_pages(), self.browser_check().refusal());
        let (ranks, order) = self.keep.dispatch_order(site, self.endpoint.id());
        let rank = order
            .iter()
            .position(|id| *id == self.endpoint.id())
            .context("not a dispatcher")?;
        for &id in &order[..rank] {
            ensure!(
                !matches!(
                    self.dispatch_request(id, Message::Available(site.into(), bytes))
                        .await,
                    Ok(Reply::Ready)
                ),
                "higher dispatcher available"
            );
        }
        ensure!(self.keep.all_dispatchers(site) == ranks, RankingChanged);
        Ok((ranks, order[rank + 1..].to_vec()))
    }

    pub(super) async fn earlier_dispatcher_available(
        &self,
        site: &str,
        bytes: u64,
        peers: Vec<EndpointId>,
    ) -> Option<EndpointId> {
        for id in peers {
            if matches!(
                self.dispatch_request(id, Message::Available(site.into(), bytes))
                    .await,
                Ok(Reply::Ready)
            ) {
                return Some(id);
            }
        }
        None
    }

    pub(super) async fn save_dispatch(&self, state: &Crawl) -> Result<Crawl> {
        let site = state.validate()?;
        let (ranks, _) = self.dispatch_job(&site, state.footprint()?.0).await?;
        self.commit_dispatch(state, &ranks).await
    }

    pub(super) async fn commit_dispatch(
        &self,
        state: &Crawl,
        ranks: &[EndpointId],
    ) -> Result<Crawl> {
        let site = state.validate()?;
        let name = &state.crawl.name;
        let lock = self.dispatch_lock(&site, name).await;
        if let Some(old) = self.local_dispatch(&site, name).await? {
            ensure!(old.crawl == state.crawl, "crawl name already taken");
            if state.revision == 0 || old == *state {
                return Ok(old);
            }
            ensure!(
                old.end.is_none() && old.revision == state.revision,
                "stale checkpoint"
            );
        } else {
            ensure!(
                state.revision == 0 || self.dispatch.damaged(&store::path(&self.dir, &site, name)),
                "missing crawl"
            );
        }
        let mut next = state.clone();
        if state.revision > 0 && state.author != self.endpoint.id() {
            let entry = next.seen.entry(state.author).or_default();
            *entry = (*entry).max(state.revision);
        }
        next.revision = state
            .revision
            .checked_add(1)
            .context("checkpoint overflow")?;
        next.author = self.endpoint.id();
        next.signature = Some(
            self.endpoint
                .secret_key()
                .sign(&next.message(self.fleets.own.binding.network_id)?),
        );
        self.store_dispatch(next, lock, ranks).await
    }

    pub(super) async fn hand_back_dispatch(
        &self,
        state: &Crawl,
        ranks: &[EndpointId],
    ) -> Result<(Crawl, bool)> {
        let saved = self.commit_dispatch(state, ranks).await?;
        let site = saved.crawl.site()?;
        let file = store::path(&self.dir, &site, &saved.crawl.name);
        let board = self.keep.board();
        let planned = board.dispatchers(&site);
        let (_, unanswered) = board.try_now_all(Job::Dispatch, &site, Purpose::Handover);
        let [_, earlier] = board.full_repair_order(Job::Dispatch, &site, self.endpoint.id());
        let (ask, quiet): (Vec<_>, Vec<_>) =
            earlier.into_iter().partition(|id| !unanswered.contains(id));
        let mut confirmed = false;
        for id in if ask.is_empty() { quiet } else { ask } {
            match self.pass_dispatch(&site, &file, id).await {
                Ok(Reply::Saved) => {
                    confirmed = true;
                    break;
                }
                Ok(Reply::Stale) => {
                    if let Ok(Some((remote, _))) =
                        self.fetch_dispatch(id, &site, &saved.crawl.name).await
                        && (remote == saved || remote.supersedes(&saved, &planned))
                    {
                        confirmed = true;
                    }
                }
                _ => {}
            }
        }
        Ok((saved, confirmed))
    }

    pub(super) async fn first_dispatch(
        &self,
        site: &str,
        name: &str,
        accepts: impl Fn(&Crawl) -> bool,
    ) -> Result<Option<(Crawl, Activity)>> {
        let board = self.keep.board();
        let ranks = board.all_dispatchers(site);
        let planned = board.dispatchers(site);
        let (ask, unanswered) = board.try_now_all(Job::Dispatch, site, Purpose::Read);
        let mut newest: Option<(Crawl, Activity)> = None;
        let mut missing = 0;
        for group in [ask, unanswered] {
            if newest.is_some() || missing > 0 || group.is_empty() {
                break;
            }
            for id in group {
                let (state, activity) = match self.fetch_dispatch(id, site, name).await {
                    Ok(Some(pair)) if accepts(&pair.0) => pair,
                    Ok(None) => {
                        missing += 1;
                        continue;
                    }
                    _ => continue,
                };
                if state.end.is_some() || matches!(activity, Activity::Collecting) {
                    newest = Some((state, activity));
                    break;
                }
                if newest.as_ref().is_none_or(|(old, previous)| {
                    state.wins_over(old, &planned)
                        || (state == *old && activity.priority() > previous.priority())
                }) {
                    newest = Some((state, activity));
                }
            }
        }
        let current = self.keep.board();
        let everyone =
            missing > 0 && missing == ranks.len() && current.all_dispatchers(site) == ranks;
        let gone = self
            .crawls
            .missing_for_a_minute(site, name, everyone.then_some(current));
        ensure!(newest.is_some() || gone, owc_crawl::Waiting::Dispatcher);
        Ok(newest)
    }

    async fn fetch_dispatch(
        &self,
        id: EndpointId,
        site: &str,
        name: &str,
    ) -> Result<Option<(Crawl, Activity)>> {
        if id == self.endpoint.id() {
            let state = self.local_dispatch(site, name).await?;
            ensure!(
                state.is_some() || !self.dispatch.damaged(&store::path(&self.dir, site, name)),
                DamagedCheckpoint
            );
            return Ok(
                state.map(|state| (state, self.dispatch.activity((site.into(), name.into()))))
            );
        }
        self.read_progress(id, site, name).await
    }

    #[cfg(test)]
    pub(super) async fn dispatch_status(&self, site: &str, name: &str) -> Result<Option<Crawl>> {
        Ok(self
            .dispatch_status_skipping(site, name, &BTreeSet::new())
            .await?
            .0)
    }

    async fn dispatch_status_skipping(
        &self,
        site: &str,
        name: &str,
        skip: &BTreeSet<EndpointId>,
    ) -> Result<(Option<Crawl>, bool)> {
        let board = self.keep.board();
        let planned = board.dispatchers(site);
        let (ask, unanswered) = board.try_now_all(Job::Dispatch, site, Purpose::Read);
        let mut found: Option<Crawl> = None;
        let mut collecting = false;
        let mut answered = 0;
        for group in [ask, unanswered] {
            if answered > 0 || group.is_empty() {
                break;
            }
            for id in group {
                if skip.contains(&id) {
                    continue;
                }
                let reply = match self.fetch_dispatch(id, site, name).await {
                    Err(error)
                        if error.is::<super::protocol::NoAnswer>()
                            || error.is::<DamagedCheckpoint>() =>
                    {
                        continue;
                    }
                    Err(_) => self.fetch_dispatch(id, site, name).await,
                    reply => reply,
                };
                let Ok(reply) = reply else {
                    continue;
                };
                answered += 1;
                if let Some((state, activity)) = reply {
                    collecting |=
                        id != self.endpoint.id() && matches!(activity, Activity::Collecting);
                    if let Some(old) = &found {
                        ensure!(
                            old.crawl == state.crawl
                                && (old == &state
                                    || old.supersedes(&state, &planned)
                                    || state.supersedes(old, &planned)
                                    || old.priority(&planned) != state.priority(&planned)),
                            "conflicting dispatcher checkpoints"
                        );
                        if !state.wins_over(old, &planned) {
                            continue;
                        }
                    }
                    found = Some(state);
                }
            }
        }
        #[cfg(test)]
        if answered == 0 {
            self.reached_gate.notify_one();
        }
        ensure!(answered > 0, "no dispatcher answered");
        Ok((found, collecting))
    }

    pub(super) async fn resume_dispatch(
        &self,
        site: &str,
        name: &str,
    ) -> Result<Option<(Crawl, Running<'_>)>> {
        let size = tokio::fs::metadata(store::path(&self.dir, site, name))
            .await
            .map_or(1, |info| info.len());
        let own = self.endpoint.id();
        let earlier = self.keep.earlier_dispatchers(site, own);
        let (ranks, later) = self.dispatch_job(site, size).await?;
        let board = self.keep.board();
        let planned = board.dispatchers(site);
        let (_, unanswered) = board.try_now_all(Job::Dispatch, site, Purpose::Handover);
        let running = if earlier.is_empty() {
            let Some(running) = self.claim(site, name) else {
                return Ok(None);
            };
            Some(running)
        } else {
            None
        };
        #[cfg(test)]
        {
            self.reached_gate.notify_one();
            drop(self.reply_gate.lock().await);
        }
        let mut failed = BTreeSet::new();
        for id in ranks
            .iter()
            .copied()
            .take_while(|id| *id != own)
            .filter(|id| !unanswered.contains(id))
            .chain(later)
        {
            if unanswered.contains(&id) {
                continue;
            }
            match self
                .dispatch_request(id, Message::Running(site.into(), name.into()))
                .await
            {
                Ok(Reply::Busy) => return Ok(None),
                Err(_) => {
                    failed.insert(id);
                }
                _ => {}
            }
        }
        let (mut latest, collecting_elsewhere) =
            self.dispatch_status_skipping(site, name, &failed).await?;
        if collecting_elsewhere {
            return Ok(None);
        }
        let mut available = None;
        if latest.as_ref().is_none_or(|state| state.end.is_none()) {
            for id in earlier {
                match self
                    .dispatch_request(id, Message::Running(site.into(), name.into()))
                    .await
                {
                    Ok(Reply::Busy) => return Ok(None),
                    Ok(_) => {
                        if let Ok(Some((higher, activity))) =
                            self.fetch_dispatch(id, site, name).await
                        {
                            if matches!(activity, Activity::Collecting) {
                                return Ok(None);
                            }
                            if latest
                                .as_ref()
                                .is_none_or(|old| higher.wins_over(old, &planned))
                            {
                                latest = Some(higher);
                            }
                        }
                        if matches!(
                            self.dispatch_request(id, Message::Available(site.into(), size))
                                .await,
                            Ok(Reply::Ready)
                        ) {
                            available = Some(id);
                            break;
                        }
                    }
                    Err(_) => {}
                }
            }
        }
        let Some(mut state) = latest else {
            return Ok(None);
        };
        let Some(running) = running.or_else(|| self.claim(site, name)) else {
            return Ok(None);
        };
        if state.end.is_none() && state.author != own {
            let author_is_collecting = async {
                !ranks.contains(&state.author)
                    && self.dispatch_running(state.author, site, name).await
            };
            let board_changed = async {
                let mut view = self.keep.board_view();
                ranks.len() == 1
                    && tokio::time::timeout(
                        super::protocol::HANDSHAKE,
                        view.wait_for(|board| board.all_dispatchers(site) != ranks),
                    )
                    .await
                    .is_ok()
            };
            let (collecting, changed) = tokio::join!(author_is_collecting, board_changed);
            if collecting || changed {
                return Ok(None);
            }
        }
        let guard = self.dispatch_lock(site, name).await;
        let old = self.local_dispatch(site, name).await?;
        if old.as_ref() != Some(&state) {
            ensure!(old.is_none_or(|old| state.supersedes(&old, &planned)));
            state = self.store_dispatch(state, guard, &ranks).await?;
        } else {
            ensure!(self.keep.all_dispatchers(site) == ranks, RankingChanged);
        }
        if let Some(id) = available {
            let file = store::path(&self.dir, site, name);
            self.pass_dispatch(site, &file, id).await?;
            return Ok(None);
        }
        Ok(state.end.is_none().then_some((state, running)))
    }

    pub(super) async fn repair_dispatch(&self, site: &str, name: &str, scan: bool) -> Result<()> {
        let board = self.keep.board();
        let planned = board.dispatchers(site);
        ensure!(scan || !planned.is_empty());
        let state = self.local_dispatch(site, name).await?;
        if scan {
            let open = state.as_ref().is_some_and(|s| s.end.is_none());
            self.dispatch.track(site.into(), name.into(), open);
        }
        ensure!(!planned.is_empty());
        let Some(state) = state else {
            return Ok(());
        };
        let own = self.endpoint.id();
        let digest = state.footprint()?.1;
        let active = board.active_dispatchers(site, own);
        let all = board.all_dispatchers(site);
        let (_, unanswered) = board.try_now_all(Job::Dispatch, site, Purpose::Handover);
        let limit = planned.len();
        let mut earlier_confirmed = 0usize;
        let mut checked_planned = false;
        let mut needs_planned_handover = false;
        let mut author_running = false;
        if !planned.contains(&own) {
            let is_active = self
                .dispatch
                .active
                .lock()
                .unwrap()
                .contains_key(&(site.into(), name.into()));
            if !is_active {
                author_running = state.end.is_none()
                    && state.author != own
                    && self.dispatch_running(state.author, site, name).await;
                if !author_running {
                    let path = store::path(&self.dir, site, name);
                    let (ask, quiet) = board.try_now(Job::Dispatch, site, Purpose::Handover);
                    let mut confirmed = quiet.is_empty() && ask == planned;
                    for id in ask {
                        let has = match self.fetch_dispatch(id, site, name).await {
                            Ok(Some((copy, _)))
                                if copy == state || copy.supersedes(&state, &planned) =>
                            {
                                true
                            }
                            Ok(Some((copy, _)))
                                if !state.continues(&copy)
                                    && (copy.author != state.author
                                        || !state.supersedes(&copy, &planned)) =>
                            {
                                false
                            }
                            Ok(_) => {
                                matches!(
                                    self.pass_dispatch(site, &path, id).await,
                                    Ok(Reply::Saved)
                                )
                            }
                            Err(_) => false,
                        };
                        earlier_confirmed += usize::from(has);
                        confirmed &= has;
                    }
                    checked_planned = true;
                    if confirmed {
                        let guard = self.dispatch_lock(site, name).await;
                        ensure!(
                            planned == self.keep.dispatchers(site)
                                && self.local_dispatch(site, name).await? == Some(state)
                        );
                        self.remove_dispatch(site, name, guard).await?;
                        self.dispatch.track(site.to_owned(), name.to_owned(), false);
                        return Ok(());
                    }
                    needs_planned_handover = !active.contains(&own);
                }
            }
        }
        if !all.contains(&own) {
            ensure!(!needs_planned_handover, "missing dispatcher copy");
            return Ok(());
        }
        let mut higher_has_it = earlier_confirmed > 0 || active.first() == Some(&own);
        let [mut later, mut earlier] = board.full_repair_order(Job::Dispatch, site, own);
        later.retain(|id| !unanswered.contains(id));
        earlier
            .retain(|id| !unanswered.contains(id) && (!checked_planned || !planned.contains(id)));
        let priority_ranks = if planned.contains(&own) {
            &planned
        } else {
            &active
        };
        let sync_peer = async |id: EndpointId| -> Result<Option<bool>> {
            match self.dispatch_head(id, site, name).await {
                Ok(Reply::DispatchHead(author, revision, hash))
                    if (priority_ranks.contains(&author), revision)
                        >= state.priority(priority_ranks) =>
                {
                    if digest != hash {
                        ensure!(
                            (priority_ranks.contains(&author), revision)
                                > state.priority(priority_ranks),
                            "conflicting dispatcher checkpoints"
                        );
                        let (newer, staged) = self
                            .read_snapshot(id, site, name)
                            .await?
                            .context("missing dispatcher copy")?;
                        if matches!(self.accept_dispatch(id, newer, staged).await?, Reply::Saved) {
                            return Ok(Some(true));
                        }
                        let path = store::path(&self.dir, site, name);
                        if !matches!(self.pass_dispatch(site, &path, id).await, Ok(Reply::Saved)) {
                            return Ok(None);
                        }
                    }
                    Ok(Some(false))
                }
                Ok(Reply::Missing | Reply::DispatchHead(..)) => {
                    let path = store::path(&self.dir, site, name);
                    match self.pass_dispatch(site, &path, id).await {
                        Ok(Reply::Saved) => Ok(Some(false)),
                        Ok(Reply::Stale) => {
                            if let Ok(Some((newer, staged))) =
                                self.read_snapshot(id, site, name).await
                                && newer.continues(&state)
                            {
                                self.accept_dispatch(id, newer, staged).await?;
                                return Ok(Some(true));
                            }
                            Ok(None)
                        }
                        _ => Ok(None),
                    }
                }
                _ => Ok(None),
            }
        };
        if earlier_confirmed + 1 >= limit {
            later.clear();
            earlier.clear();
        }
        let check_earlier_first =
            !earlier.is_empty() && earlier_confirmed + earlier.len() + 1 >= limit;
        if check_earlier_first {
            for id in earlier {
                let Some(adopted) = sync_peer(id).await? else {
                    continue;
                };
                higher_has_it = true;
                if adopted {
                    return Ok(());
                }
                earlier_confirmed += 1;
                if earlier_confirmed + 1 >= limit {
                    later.clear();
                    break;
                }
            }
            for id in later {
                let Some(adopted) = sync_peer(id).await? else {
                    continue;
                };
                if adopted {
                    return Ok(());
                }
                if self.keep.dispatchers(site) == planned
                    && let Some(confirmation) = self
                        .dispatch
                        .active
                        .lock()
                        .unwrap()
                        .get_mut(&(site.into(), name.into()))
                        .and_then(Option::take)
                {
                    confirmation.send(owc_crawl::Update::Saved {
                        name: format!("{site}/{name}"),
                        copies: 2,
                        holders: planned.len(),
                        local: true,
                    });
                }
                break;
            }
        } else {
            for id in later {
                let Some(adopted) = sync_peer(id).await? else {
                    continue;
                };
                if adopted {
                    return Ok(());
                }
                if self.keep.dispatchers(site) == planned
                    && let Some(confirmation) = self
                        .dispatch
                        .active
                        .lock()
                        .unwrap()
                        .get_mut(&(site.into(), name.into()))
                        .and_then(Option::take)
                {
                    confirmation.send(owc_crawl::Update::Saved {
                        name: format!("{site}/{name}"),
                        copies: 2,
                        holders: planned.len(),
                        local: true,
                    });
                }
                break;
            }
            if !higher_has_it {
                for id in earlier {
                    let Some(adopted) = sync_peer(id).await? else {
                        continue;
                    };
                    higher_has_it = true;
                    if adopted {
                        return Ok(());
                    }
                    break;
                }
            }
        }
        ensure!(!needs_planned_handover, "missing dispatcher copy");
        ensure!(
            higher_has_it || author_running,
            "no higher dispatcher has the checkpoint"
        );
        Ok(())
    }

    pub(super) async fn run_dispatch(&self) {
        tokio::join!(self.reconcile_dispatch(), self.collect_dispatch());
    }

    async fn collect_dispatch(&self) {
        use futures::{StreamExt, stream::FuturesUnordered};
        let mut active = FuturesUnordered::new();
        let mut retry = tokio::time::interval(Duration::from_secs(3));
        let mut pending = BTreeSet::new();
        let mut checking = BTreeSet::new();
        loop {
            tokio::select! {
                Some(key) = active.next() => { checking.remove(&key); }
                _ = retry.tick() => {
                    if self.helper.get().is_some() {
                        pending.extend(self.dispatch.unfinished.lock().unwrap().iter().cloned());
                    }
                }
            }
            while active.len() < super::routes::FANOUT
                && let Some(key) = pending.pop_first()
            {
                if !self.dispatch.active.lock().unwrap().contains_key(&key)
                    && checking.insert(key.clone())
                {
                    active.push(async move {
                        if let Err(error) = self.recover_dispatch(&key.0, &key.1).await {
                            tracing::debug!(
                                site = %key.0,
                                crawl = %key.1,
                                error = format!("{error:#}"),
                                "recovering a crawl's dispatch failed"
                            );
                        }
                        key
                    });
                }
            }
        }
    }

    async fn reconcile_dispatch(&self) {
        let mut round = tokio::time::interval(ROUND);
        let mut failed = BTreeSet::new();
        let mut delay = FIRST_RETRY;
        let mut retry = tokio::time::Instant::now();
        loop {
            let (scan, due) = tokio::select! {
                _ = self.dispatch.changed.notified() => (false, false),
                _ = tokio::time::sleep_until(retry), if !failed.is_empty() => (false, true),
                _ = round.tick() => (true, true),
                _ = self.keep.dispatch_changed.notified() => {
                    delay = FIRST_RETRY;
                    (true, true)
                }
            };
            let mut keys = std::mem::take(&mut *self.dispatch.dirty.lock().unwrap());
            if due {
                keys.append(&mut failed);
            }
            let schedule = failed.is_empty();
            if scan && let Ok(all) = self.dispatch_keys().await {
                keys.extend(all);
            }
            for key in keys {
                let (site, name) = &key;
                let Err(error) = self.repair_dispatch(site, name, scan).await else {
                    failed.remove(&key);
                    continue;
                };
                tracing::debug!(
                    %site,
                    crawl = %name,
                    error = format!("{error:#}"),
                    "repairing a crawl's dispatch failed"
                );
                if self.dispatch.unfinished.lock().unwrap().contains(&key) {
                    failed.insert(key);
                }
            }
            if failed.is_empty() {
                delay = FIRST_RETRY;
            } else if schedule {
                retry = tokio::time::Instant::now() + delay;
                delay = ROUND.min(delay * 2);
            }
        }
    }
}
