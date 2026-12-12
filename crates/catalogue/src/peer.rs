use std::collections::BTreeMap;

use crate::disk::{Disk, DiskFailed};
use crate::message::{self, Answer, Held, ShelfLists};
use crate::raft::Stopped;
use crate::{Librarian, Lists, Out, PeerId, Settings, Shelf, Time};

pub struct PeerShelf<D: Disk> {
    me: PeerId,
    seed: u64,
    settings: Settings,
    lists: Lists,
    librarian: Option<Librarian<D>>,
    limit: usize,
    pub too_large: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Request {
    pub to: PeerId,
    pub body: Vec<u8>,
}

impl<D: Disk> PeerShelf<D> {
    pub fn new(me: PeerId, seed: u64, settings: Settings, limit: usize) -> Self {
        Self {
            me,
            seed,
            settings,
            lists: Lists::default(),
            librarian: None,
            limit,
            too_large: 0,
        }
    }

    pub fn librarian(&self) -> Option<&Librarian<D>> {
        self.librarian.as_ref()
    }

    pub fn into_disk(self) -> Option<D> {
        self.librarian.map(Librarian::into_disk)
    }

    fn start(
        &mut self,
        now: Time,
        open: impl FnOnce() -> Result<D, DiskFailed>,
    ) -> Result<&mut Librarian<D>, Stopped> {
        if self.librarian.is_none() {
            let disk = open().map_err(|_| Stopped(crate::raft::DISK_FAILED.to_owned()))?;
            self.librarian = Some(
                Librarian::start(
                    self.me,
                    Shelf::whole_row(),
                    self.settings.clone(),
                    disk,
                    self.seed,
                    now,
                    self.lists.clone(),
                )
                .map_err(|(why, _)| why)?,
            );
        }
        Ok(self.librarian.as_mut().unwrap())
    }

    pub fn update(
        &mut self,
        now: Time,
        mut lists: Lists,
        has_folder: bool,
        open: impl FnOnce() -> Result<D, DiskFailed>,
    ) -> Result<Vec<Request>, Stopped> {
        lists.fixed.retain(|list| list.name >= lists.kept_from);
        self.lists = lists;
        if self.librarian.is_none()
            && !has_folder
            && !self.lists.fixed.iter().any(|list| list.gives(&self.me))
        {
            return Ok(Vec::new());
        }
        self.start(now, open)?;
        let librarian = self.librarian.as_mut().unwrap();
        librarian.hold_lists(&self.lists);
        let before = librarian.name();
        let outs = librarian.settle_lists(now);
        self.finish(before, outs)
    }

    fn held(&self) -> ShelfLists<'_> {
        let mut lists = BTreeMap::new();
        let running = self.librarian().and_then(Librarian::name);
        let fixed = self.lists.fixed.iter().filter(|_| self.librarian.is_none());
        let own = self.librarian().into_iter().flat_map(Librarian::lists);
        for list in fixed.chain(own) {
            lists.insert(
                list.name,
                Held {
                    fingerprint: list.fingerprint,
                    librarians: &list.librarians,
                    fixed: true,
                },
            );
        }
        ShelfLists {
            lists,
            running,
            kept_from: self.lists.kept_from,
            has_librarian: self.librarian.is_some(),
        }
    }

    pub fn take(
        &mut self,
        now: Time,
        from: PeerId,
        body: &[u8],
        open: impl FnOnce() -> Result<D, DiskFailed>,
    ) -> Result<(Answer, Vec<Request>), Stopped> {
        let checked = match message::check(self.me, from, body, &self.settings, |name| {
            name.is_empty().then(|| self.held())
        }) {
            Ok(checked) => checked,
            Err(why) => return Ok((why, Vec::new())),
        };
        let librarian = self.start(now, open)?;
        let before = librarian.name();
        let outs = librarian.talk(now, checked.from, checked.bytes);
        Ok((Answer::Taken, self.finish(before, outs)?))
    }

    pub fn tick(&mut self, now: Time) -> Result<Vec<Request>, Stopped> {
        let Some(librarian) = self.librarian.as_mut() else {
            return Ok(Vec::new());
        };
        let before = librarian.name();
        let outs = librarian.tick(now);
        self.finish(before, outs)
    }

    fn finish(
        &mut self,
        before: Option<crate::ListName>,
        outs: Vec<Out>,
    ) -> Result<Vec<Request>, Stopped> {
        let librarian = self.librarian.as_mut().unwrap();
        if let Some(why) = librarian.stopped() {
            return Err(why.clone());
        }
        if before != librarian.name() {
            librarian.hold_lists(&self.lists);
        }
        let mut requests = Vec::new();
        for out in outs {
            if let Out::Talk { to, bytes } = out
                && let Some(body) = self.held().wrap("", &bytes)
            {
                if body.len() > self.limit {
                    self.too_large += 1;
                } else {
                    requests.push(Request { to, body });
                }
            }
        }
        Ok(requests)
    }
}

#[derive(Default)]
pub struct Calls {
    reaching: BTreeMap<PeerId, Option<Time>>,
    compared: BTreeMap<PeerId, Time>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ResultOfCall {
    NotConnected,
    Answer(Answer),
    Busy,
    NoAnswer,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Next {
    Reach,
    CompareNotes,
}

const AGAIN: Time = 3_000;

impl Calls {
    pub fn send(&mut self, now: Time, peer: PeerId) -> bool {
        self.reaching
            .retain(|_, after| after.is_none_or(|after| after > now));
        !self.reaching.contains_key(&peer)
    }

    pub fn result(&mut self, now: Time, peer: PeerId, result: ResultOfCall) -> Option<Next> {
        match result {
            ResultOfCall::NotConnected if self.send(now, peer) => {
                self.reaching.insert(peer, None);
                Some(Next::Reach)
            }
            ResultOfCall::Answer(Answer::ListNotHeld(_)) => {
                self.compared.retain(|_, after| *after > now);
                if let std::collections::btree_map::Entry::Vacant(entry) = self.compared.entry(peer)
                {
                    entry.insert(now.saturating_add(AGAIN));
                    Some(Next::CompareNotes)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    pub fn reached(&mut self, now: Time, peer: PeerId, connected: bool) {
        if connected {
            self.reaching.remove(&peer);
        } else {
            self.reaching.insert(peer, Some(now.saturating_add(AGAIN)));
        }
    }
}

#[cfg(test)]
mod tests;
