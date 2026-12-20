mod store;
use super::{Hash, Replication, Reply, Request};
use anyhow::{Context, Result, bail, ensure};
use iroh::EndpointId;
use owc_store::{EndNote, SavedWant};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, time::Duration};
pub(super) use store::{Store, inventory};
use url::Url;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Pending {
    pub linked: Url,
    pub jump: bool,
    pub keep: bool,
    pub follows: Option<[u8; 32]>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Checkpoint {
    pub visited: BTreeMap<String, Option<[u8; 32]>>,
    pub matched: u64,
    pub pending: Vec<Pending>,
    pub clock: i64,
    pub next_at: i64,
    pub interval_micros: u64,
    pub recent: Vec<Duration>,
    pub releases: Vec<i64>,
    pub capped: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Crawl {
    revision: u64,
    pub want: SavedWant,
    pub checkpoint: Checkpoint,
    pub end: Option<EndNote>,
}

impl Crawl {
    pub(super) fn new(want: SavedWant) -> Self {
        Self {
            revision: 0,
            want,
            checkpoint: Default::default(),
            end: None,
        }
    }
    fn validate(&self) -> Result<String> {
        let site = self.want.site()?;
        ensure!(!self.want.name.contains('/') && self.want.limit <= owc_crawl::CEILING);
        owc_crawl::Pattern::parse(&self.want.pattern)?;
        ensure!(self.checkpoint.matched <= self.want.limit);
        if let Some(end) = &self.end {
            ensure!(
                end.site == site
                    && end.name == self.want.name
                    && end.began == self.want.began
                    && end.ended >= end.began
            );
        }
        Ok(site)
    }
    fn digest(&self) -> Result<Hash> {
        Ok(Hash::new(serde_json::to_vec(self)?))
    }
}

#[derive(Serialize, Deserialize)]
pub(super) enum Message {
    Start(SavedWant),
    Copy(Box<Crawl>),
    Read(String, String),
    Head(String, String),
    Available(String, u64),
}

impl Replication {
    async fn dispatch_request(&self, id: EndpointId, msg: Message) -> Result<Reply> {
        self.ask(self.address(id).await, Request::Dispatch(Box::new(msg)))
            .await
    }

    pub(super) async fn receive_dispatch(
        &self,
        peer: EndpointId,
        message: Message,
    ) -> Result<Reply> {
        self.settings.read()?;
        match message {
            Message::Start(want) => {
                self.save_dispatch(&Crawl::new(want)).await?;
                Ok(Reply::Saved)
            }
            Message::Copy(state) => {
                let site = state.validate()?;
                let name = &state.want.name;
                let ranks = self.keep.dispatch_holders(&site);
                ensure!(
                    ranks.contains(&peer)
                        && ranks.contains(&self.endpoint.id())
                        && state.revision > 0
                );
                let lock = self.dispatch_lock(&site, name).await;
                if let Some(old) = self.local_dispatch(&site, name).await? {
                    if old == *state {
                        return Ok(Reply::Saved);
                    }
                    if old.want != state.want || old.end.is_some() || old.revision >= state.revision
                    {
                        return Ok(Reply::Stale);
                    }
                }
                self.store_dispatch(&state, lock, &ranks, &[]).await?;
                self.dispatch
                    .dirty
                    .lock()
                    .unwrap()
                    .insert((site, name.clone()));
                self.dispatch.changed.notify_one();
                Ok(Reply::Saved)
            }
            Message::Available(site, bytes) => {
                ensure!(
                    self.keep
                        .dispatch_holders(&site)
                        .contains(&self.endpoint.id())
                        && self.admits(bytes)
                );
                Ok(Reply::Ready)
            }
            Message::Head(site, name) => {
                ensure!(
                    self.keep
                        .dispatch_holders(&site)
                        .contains(&self.endpoint.id())
                );
                Ok(match self.local_dispatch(&site, &name).await? {
                    Some(state) => Reply::DispatchHead(state.revision, state.digest()?),
                    None => Reply::Missing,
                })
            }
            Message::Read(site, name) => {
                ensure!(
                    self.keep
                        .dispatch_holders(&site)
                        .contains(&self.endpoint.id())
                );
                Ok(match self.local_dispatch(&site, &name).await? {
                    Some(state) => Reply::Dispatch(Box::new(state)),
                    None => Reply::Missing,
                })
            }
        }
    }

    async fn pass_dispatch(&self, state: &Crawl, ranks: &[EndpointId]) -> Result<()> {
        for &id in ranks {
            match self
                .dispatch_request(id, Message::Copy(Box::new(state.clone())))
                .await
            {
                Ok(Reply::Saved) => return Ok(()),
                Ok(Reply::Stale) => bail!("dispatcher has a different checkpoint"),
                _ => (),
            }
        }
        bail!("no downstream dispatcher confirmed saving the checkpoint")
    }

    async fn dispatch_role(&self, site: &str, state: &Crawl) -> Result<(Vec<EndpointId>, usize)> {
        let ranks = self.keep.dispatch_holders(site);
        let rank = ranks
            .iter()
            .position(|id| *id == self.endpoint.id())
            .context("not a dispatcher")?;
        for &id in &ranks[..rank] {
            ensure!(
                !matches!(
                    self.dispatch_request(
                        id,
                        Message::Available(site.into(), serde_json::to_vec(state)?.len() as u64)
                    )
                    .await,
                    Ok(Reply::Ready)
                ),
                "higher dispatcher available"
            );
        }
        Ok((ranks, rank))
    }

    pub(super) async fn save_dispatch(&self, state: &Crawl) -> Result<Crawl> {
        let site = state.validate()?;
        let name = &state.want.name;
        let (ranks, rank) = self.dispatch_role(&site, state).await?;
        let downstream = &ranks[rank + 1..];
        let lock = self.dispatch_lock(&site, name).await;
        let mut next = state.clone();
        if let Some(old) = self.local_dispatch(&site, name).await? {
            ensure!(old.want == state.want, "want name already taken");
            if state.revision == 0 || old == *state {
                if !downstream.is_empty() {
                    self.pass_dispatch(&old, downstream).await?;
                }
                return Ok(old);
            }
            ensure!(
                old.end.is_none() && old.revision == state.revision,
                "stale checkpoint"
            );
        } else {
            ensure!(state.revision == 0, "missing want");
        }
        next.revision = state
            .revision
            .checked_add(1)
            .context("checkpoint overflow")?;
        self.store_dispatch(&next, lock, &ranks, downstream).await?;
        Ok(next)
    }

    #[cfg_attr(not(test), expect(dead_code))]
    pub(super) async fn route_dispatch(&self, want: SavedWant) -> Result<EndpointId> {
        for id in self.keep.dispatch_holders(&want.site()?) {
            let saved = if id == self.endpoint.id() {
                self.save_dispatch(&Crawl::new(want.clone())).await.is_ok()
            } else {
                matches!(
                    self.dispatch_request(id, Message::Start(want.clone()))
                        .await,
                    Ok(Reply::Saved)
                )
            };
            if saved {
                return Ok(id);
            }
        }
        bail!("no dispatcher confirmed saving the want")
    }
    async fn fetch_dispatch(
        &self,
        id: EndpointId,
        site: &str,
        name: &str,
    ) -> Result<Option<Crawl>> {
        if id == self.endpoint.id() {
            return self.local_dispatch(site, name).await;
        }
        match self
            .dispatch_request(id, Message::Read(site.into(), name.into()))
            .await?
        {
            Reply::Dispatch(state) => {
                ensure!(state.validate()? == site && state.want.name == name && state.revision > 0);
                Ok(Some(*state))
            }
            Reply::Missing => Ok(None),
            _ => bail!("dispatcher refused the read"),
        }
    }

    pub(super) async fn dispatch_status(&self, site: &str, name: &str) -> Result<Option<Crawl>> {
        let mut found: Option<Crawl> = None;
        let mut answered = false;
        for id in self.keep.dispatch_holders(site) {
            if let Ok(reply) = self.fetch_dispatch(id, site, name).await {
                answered = true;
                if let Some(state) = reply {
                    if let Some(old) = &found {
                        ensure!(
                            old.want == state.want
                                && (old.revision != state.revision || old == &state),
                            "conflicting dispatcher checkpoints"
                        );
                        if old.revision >= state.revision {
                            continue;
                        }
                    }
                    found = Some(state);
                }
            }
        }
        ensure!(answered, "no dispatcher answered");
        Ok(found)
    }

    #[cfg_attr(not(test), expect(dead_code))]
    pub(super) async fn resume_dispatch(&self, site: &str, name: &str) -> Result<Option<Crawl>> {
        let Some(state) = self.dispatch_status(site, name).await? else {
            return Ok(None);
        };
        let (ranks, _) = self.dispatch_role(site, &state).await?;
        let guard = self.dispatch_lock(site, name).await;
        let old = self.local_dispatch(site, name).await?;
        if old.as_ref() != Some(&state) {
            ensure!(old.is_none_or(|old| old.revision < state.revision
                && old.want == state.want
                && old.end.is_none()));
            self.store_dispatch(&state, guard, &ranks, &[]).await?;
        }
        Ok(state.end.is_none().then_some(state))
    }

    pub(super) async fn repair_dispatch(&self, site: &str, name: &str) -> Result<()> {
        let ranks = self.keep.dispatch_holders(site);
        ensure!(!ranks.is_empty());
        let own = self.endpoint.id();
        let Some(state) = self.local_dispatch(site, name).await? else {
            return Ok(());
        };
        let digest = state.digest()?;
        let Some(rank) = ranks.iter().position(|id| *id == own) else {
            for &id in &ranks {
                let copy = self
                    .fetch_dispatch(id, site, name)
                    .await?
                    .context("missing dispatcher copy")?;
                ensure!(
                    copy == state
                        || (copy.want == state.want
                            && copy.revision > state.revision
                            && state.end.is_none())
                );
            }
            let guard = self.dispatch_lock(site, name).await;
            ensure!(
                ranks == self.keep.dispatch_holders(site)
                    && self.local_dispatch(site, name).await? == Some(state)
            );
            return self.remove_dispatch(site, name, guard).await;
        };
        for neighbours in [&ranks[rank + 1..], &ranks[..rank]] {
            for &id in neighbours {
                match self
                    .dispatch_request(id, Message::Head(site.into(), name.into()))
                    .await
                {
                    Ok(Reply::DispatchHead(revision, hash)) if revision >= state.revision => {
                        if revision > state.revision {
                            let newer = self
                                .fetch_dispatch(id, site, name)
                                .await?
                                .context("missing dispatcher copy")?;
                            self.receive_dispatch(id, Message::Copy(Box::new(newer)))
                                .await?;
                        } else {
                            ensure!(digest == hash, "conflicting dispatcher checkpoints");
                        }
                        break;
                    }
                    Ok(Reply::Missing | Reply::DispatchHead(..))
                        if self.pass_dispatch(&state, &[id]).await.is_ok() =>
                    {
                        break;
                    }
                    _ => (),
                }
            }
        }
        Ok(())
    }

    pub(super) async fn run_dispatch(&self) {
        let mut retry = tokio::time::interval(Duration::from_secs(30));
        loop {
            let scan = tokio::select! {
                _ = self.dispatch.changed.notified() => false,
                _ = retry.tick() => true,
                _ = self.keep.dispatch_changed.notified() => true,
            };
            let mut keys = std::mem::take(&mut *self.dispatch.dirty.lock().unwrap());
            if scan && let Ok(all) = self.dispatch_keys().await {
                keys.extend(all);
            }
            for (site, name) in keys {
                let _ = self.repair_dispatch(&site, &name).await;
            }
        }
    }
}
