use std::collections::{BTreeMap, BTreeSet};

use minicbor::bytes::ByteArray;
use minicbor::{Decode, Encode};

use crate::keys::sha256;
use crate::list::{Counted, Ranking, two_thirds, watchers};
use crate::note::{MAX_NOTE_BYTES, SignedNote, SignedRestart};
use crate::state::NetworkState;
use crate::types::{
    ListSettings, MAX_WATCHERS, MembershipError, SignedEnvelope, decode_strict, encode_cbor,
};

pub const KEPT_SHIFTS: u64 = 4;
const MOST_NOTES_FROM_ONE_WATCHER: usize = 2;
const SHIFTS_OF_NOTES: usize = KEPT_SHIFTS as usize + 2;
const MAX_SAVED_BYTES: usize =
    (SHIFTS_OF_NOTES * MAX_WATCHERS as usize * MOST_NOTES_FROM_ONE_WATCHER + SHIFTS_OF_NOTES + 2)
        * (MAX_NOTE_BYTES + 1024);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Encode, Decode)]
#[cbor(map)]
pub struct ListMark {
    #[n(0)]
    pub restart: u64,
    #[n(1)]
    pub shift: u64,
    #[n(2)]
    pub fingerprint: ByteArray<32>,
}

impl ListMark {
    pub fn is_newer_than(&self, other: &ListMark) -> bool {
        (self.restart, self.shift) > (other.restart, other.shift)
    }

    fn wins_a_tie_against(&self, other: &ListMark) -> bool {
        (
            self.restart,
            self.shift,
            std::cmp::Reverse(self.fingerprint),
        ) > (
            other.restart,
            other.shift,
            std::cmp::Reverse(other.fingerprint),
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(array)]
pub struct NoteId {
    #[n(0)]
    pub restart: u64,
    #[n(1)]
    pub shift: u64,
    #[n(2)]
    pub watcher: ByteArray<32>,
    #[n(3)]
    pub fingerprint: ByteArray<32>,
}

#[derive(Clone, Debug)]
struct Link {
    shift: u64,
    ranking: Ranking,
    fingerprint: [u8; 32],
    watchers: Vec<[u8; 32]>,
    counted: usize,
    fixed: bool,
}

pub struct InForce<'a> {
    pub mark: ListMark,
    pub fixed: bool,
    pub ranking: &'a Ranking,
    pub watchers: &'a [[u8; 32]],
    pub notes: usize,
}

#[derive(Encode, Decode)]
#[cbor(map)]
struct Saved {
    #[n(0)]
    shift: u64,
    #[n(1)]
    ranking: Option<Ranking>,
    #[n(2)]
    restart: Option<SignedEnvelope>,
    #[n(3)]
    notes: Vec<SignedEnvelope>,
    #[n(4)]
    fixed: Vec<Kept>,
}

#[derive(Encode, Decode)]
#[cbor(map)]
struct Kept {
    #[n(0)]
    shift: u64,
    #[n(1)]
    ranking: Ranking,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Taken {
    Kept,
    Held,
}

type NoteKey = (u64, u64, [u8; 32]);

#[derive(Default, Clone)]
pub struct Lists {
    base_shift: u64,
    base: Option<Ranking>,
    restart: Option<SignedRestart>,
    notes: BTreeMap<NoteKey, Vec<SignedNote>>,
    chain: Vec<Link>,
    fixed: Vec<Link>,
    now: u64,
}

impl Lists {
    pub fn first(peer: [u8; 32], member: [u8; 32], shift: u64) -> Lists {
        Lists {
            base_shift: shift,
            base: Some(Ranking::first(peer, member)),
            now: shift,
            ..Lists::default()
        }
    }

    pub fn has_base(&self) -> bool {
        self.base.is_some()
    }

    pub fn restart_number(&self) -> u64 {
        self.restart.as_ref().map_or(0, SignedRestart::number)
    }

    pub fn restart(&self) -> Option<&SignedRestart> {
        self.restart.as_ref()
    }

    fn window(&self) -> std::ops::RangeInclusive<u64> {
        self.now.saturating_sub(KEPT_SHIFTS)..=self.now.saturating_add(1)
    }

    fn notes_of(
        &self,
        restart: u64,
        shift: u64,
    ) -> impl Iterator<Item = (&NoteKey, &Vec<SignedNote>)> {
        self.notes
            .range((restart, shift, [0; 32])..=(restart, shift, [0xFF; 32]))
    }

    fn next_note_shift(&self, restart: u64, after: u64) -> Option<u64> {
        self.notes
            .range((restart, after.checked_add(1)?, [0; 32])..)
            .next()
            .filter(|((held, _, _), _)| *held == restart)
            .map(|((_, shift, _), _)| *shift)
    }

    pub fn advance(&mut self, now: u64, settings: &ListSettings) {
        self.now = now;
        let window = self.window();
        let restart = self.restart_number();
        let Some(mut ranking) = self.base.clone() else {
            self.notes
                .retain(|(held, shift, _), _| *held == restart && window.contains(shift));
            self.chain.clear();
            return;
        };
        let last = self.base_shift.max(now);
        let mut chain = Vec::new();
        let mut shift = self.base_shift;
        loop {
            let keep = shift >= *window.start() || shift == last;
            if !keep && self.notes_of(restart, shift).next().is_none() {
                shift = self
                    .next_note_shift(restart, shift)
                    .unwrap_or(u64::MAX)
                    .min(*window.start())
                    .min(last);
                continue;
            }
            let fingerprint = ranking.fingerprint();
            let watchers = watchers(shift, &ranking.reliable(settings), settings.watchers);
            let counted: Vec<Counted<'_>> = watchers
                .iter()
                .filter_map(
                    |watcher| match self.notes.get(&(restart, shift, *watcher)) {
                        Some(held) if held.len() == 1 && *held[0].payload().list == fingerprint => {
                            Some(Counted {
                                watcher: *watcher,
                                seen: &held[0].payload().seen,
                            })
                        }
                        _ => None,
                    },
                )
                .collect();
            let steps = two_thirds(counted.len(), watchers.len());
            let stepped = (steps && shift < last)
                .then(|| ranking.next(&watchers, &counted, settings))
                .filter(|next| !next.peers.is_empty());
            let count = counted.len();
            if keep {
                let carried = (shift < last).then(|| stepped.unwrap_or_else(|| ranking.clone()));
                chain.push(Link {
                    shift,
                    ranking,
                    fingerprint,
                    watchers,
                    counted: count,
                    fixed: shift == self.base_shift || steps,
                });
                match carried {
                    Some(carried) => ranking = carried,
                    None => break,
                }
            } else if let Some(stepped) = stepped {
                ranking = stepped;
            }
            shift += 1;
        }
        let newest_fixed = chain.iter().rposition(|link| link.fixed).unwrap_or(0);
        let kept_from = chain
            .iter()
            .position(|link| link.shift >= *window.start())
            .unwrap_or(chain.len() - 1);
        let base = newest_fixed.max(kept_from);
        self.fixed
            .extend(chain.drain(..base).filter(|link| link.fixed));
        self.fixed.retain(|link| link.shift >= *window.start());
        chain[0].fixed = true;
        self.base_shift = chain[0].shift;
        self.base = Some(chain[0].ranking.clone());
        self.chain = chain;
        self.notes
            .retain(|(held, shift, _), _| *held == restart && window.contains(shift));
    }

    fn link(&self, shift: u64) -> Option<&Link> {
        let first = self.chain.first()?.shift;
        self.chain
            .get(usize::try_from(shift.checked_sub(first)?).ok()?)
    }

    fn mark_of(link: &Link) -> ListMark {
        ListMark {
            restart: link.ranking.restart,
            shift: link.shift,
            fingerprint: ByteArray::from(link.fingerprint),
        }
    }

    pub fn in_force(&self) -> Option<InForce<'_>> {
        let link = self.chain.last()?;
        Some(InForce {
            mark: Lists::mark_of(link),
            fixed: link.fixed,
            ranking: &link.ranking,
            watchers: &link.watchers,
            notes: link.counted,
        })
    }

    pub fn last_fixed(&self) -> Option<ListMark> {
        self.chain
            .iter()
            .rev()
            .find(|link| link.fixed)
            .map(Lists::mark_of)
    }

    pub fn fixed_ranking(&self, mark: &ListMark) -> Option<&Ranking> {
        self.fixed
            .iter()
            .chain(self.link(mark.shift))
            .find(|link| link.fixed && Lists::mark_of(link) == *mark)
            .map(|link| &link.ranking)
    }

    pub fn fixed_before(&self, shift: u64) -> Option<(u64, &Ranking)> {
        self.fixed
            .iter()
            .chain(&self.chain)
            .filter(|link| link.fixed && link.shift < shift)
            .max_by_key(|link| link.shift)
            .map(|link| (link.shift, &link.ranking))
    }

    pub fn take_fixed(
        &mut self,
        shift: u64,
        ranking: Ranking,
        settings: &ListSettings,
    ) -> Result<(), MembershipError> {
        self.check_base(shift, &ranking)?;
        if shift >= self.base_shift || !self.window().contains(&shift) {
            return Err(MembershipError::new(
                "a handed fixed list is not for a kept shift before the list this peer holds",
            ));
        }
        if self.fixed.iter().any(|link| link.shift == shift) {
            return Err(MembershipError::new(
                "this peer already holds a fixed list for that shift",
            ));
        }
        let fingerprint = ranking.fingerprint();
        let watchers = watchers(shift, &ranking.reliable(settings), settings.watchers);
        let against = watchers
            .iter()
            .filter(|watcher| {
                self.notes
                    .get(&(self.restart_number(), shift, **watcher))
                    .is_some_and(|held| held.iter().all(|note| *note.payload().list != fingerprint))
            })
            .count();
        if !two_thirds(watchers.len() - against, watchers.len()) {
            return Err(MembershipError::new(
                "the notes this peer holds for that shift show the handed list was not fixed",
            ));
        }
        self.fixed.push(Link {
            shift,
            ranking,
            fingerprint,
            watchers,
            counted: 0,
            fixed: true,
        });
        self.fixed.sort_by_key(|link| link.shift);
        Ok(())
    }

    pub fn fixed_lists(&self) -> Vec<ListMark> {
        self.fixed
            .iter()
            .chain(&self.chain)
            .filter(|link| link.fixed)
            .map(Lists::mark_of)
            .collect()
    }

    pub fn watchers_of(&self, shift: u64) -> Option<&[[u8; 32]]> {
        self.link(shift).map(|link| link.watchers.as_slice())
    }

    fn watchers_for(&self, shift: u64, settings: &ListSettings) -> Vec<[u8; 32]> {
        if let Some(link) = self
            .link(shift)
            .or_else(|| self.fixed.iter().find(|link| link.shift == shift))
        {
            return link.watchers.clone();
        }
        match self.chain.last() {
            Some(last) if last.shift.checked_add(1) == Some(shift) => {
                watchers(shift, &last.ranking.reliable(settings), settings.watchers)
            }
            _ => Vec::new(),
        }
    }

    pub fn list_of(&self, shift: u64) -> Option<[u8; 32]> {
        self.link(shift).map(|link| link.fingerprint)
    }

    pub fn agrees(&self, mark: &ListMark) -> Option<bool> {
        if mark.restart != self.restart_number() {
            return None;
        }
        if self.fixed.iter().any(|link| Lists::mark_of(link) == *mark) {
            return Some(true);
        }
        self.link(mark.shift)
            .map(|link| *mark.fingerprint == link.fingerprint)
    }

    pub fn list_to_take<'a>(
        &self,
        chosen: usize,
        marks: impl IntoIterator<Item = &'a ListMark>,
    ) -> Option<ListMark> {
        let own = self.last_fixed()?;
        let held: BTreeSet<[u8; 32]> = self
            .fixed
            .iter()
            .chain(&self.chain)
            .map(|link| link.fingerprint)
            .collect();
        let mut named: BTreeMap<ListMark, usize> = BTreeMap::new();
        for mark in marks {
            if mark.restart == self.restart_number()
                && self.agrees(mark) != Some(true)
                && !held.contains(&*mark.fingerprint)
            {
                *named.entry(*mark).or_default() += 1;
            }
        }
        let counting = chosen + 1;
        named
            .into_iter()
            .find(|(mark, count)| {
                2 * count > counting || (2 * count == counting && mark.wins_a_tie_against(&own))
            })
            .map(|(mark, _)| mark)
    }

    pub fn holds_note_from(&self, shift: u64, watcher: &[u8; 32]) -> bool {
        self.notes
            .contains_key(&(self.restart_number(), shift, *watcher))
    }

    fn keep_note(
        &mut self,
        note: SignedNote,
        state: &NetworkState,
        settings: &ListSettings,
    ) -> Result<Taken, MembershipError> {
        let payload = note.payload();
        if *payload.network_id != state.network_id() {
            return Err(MembershipError::new(
                "a note belongs to a different network",
            ));
        }
        if payload.restart != self.restart_number() {
            return Err(MembershipError::new(
                "a note was made under a restart this peer does not hold",
            ));
        }
        if !self.window().contains(&payload.shift) {
            return Err(MembershipError::new(
                "a note is for a shift this peer no longer works out",
            ));
        }
        let watcher = *payload.watcher;
        if !self
            .watchers_for(payload.shift, settings)
            .contains(&watcher)
        {
            return Err(MembershipError::new(
                "a note comes from a peer that is not a watcher of its shift",
            ));
        }
        let held = self
            .notes
            .entry((payload.restart, payload.shift, watcher))
            .or_default();
        if held.len() >= MOST_NOTES_FROM_ONE_WATCHER
            || held
                .iter()
                .any(|kept| kept.fingerprint() == note.fingerprint())
        {
            return Ok(Taken::Held);
        }
        held.push(note);
        Ok(Taken::Kept)
    }

    pub fn take_note(
        &mut self,
        note: SignedNote,
        state: &NetworkState,
        settings: &ListSettings,
    ) -> Result<Taken, MembershipError> {
        let taken = self.keep_note(note, state, settings)?;
        if taken == Taken::Kept {
            let now = self.now;
            self.advance(now, settings);
        }
        Ok(taken)
    }

    pub fn note_ids(&self) -> Vec<NoteId> {
        self.notes
            .iter()
            .flat_map(|((restart, shift, watcher), held)| {
                held.iter().map(move |note| NoteId {
                    restart: *restart,
                    shift: *shift,
                    watcher: ByteArray::from(*watcher),
                    fingerprint: ByteArray::from(note.fingerprint()),
                })
            })
            .collect()
    }

    pub fn notes_fingerprint(&self) -> [u8; 32] {
        let mut bytes = Vec::new();
        for id in self.note_ids() {
            bytes.extend_from_slice(&id.fingerprint[..]);
        }
        sha256(&bytes)
    }

    pub fn note(&self, fingerprint: &[u8; 32]) -> Option<&SignedNote> {
        self.notes
            .values()
            .flatten()
            .find(|note| note.fingerprint() == *fingerprint)
    }

    pub fn wanted(&self, ids: &[NoteId], settings: &ListSettings) -> Vec<[u8; 32]> {
        let restart = self.restart_number();
        let window = self.window();
        let mut watchers_by_shift: BTreeMap<u64, Vec<[u8; 32]>> = BTreeMap::new();
        let mut asked: BTreeMap<(u64, [u8; 32]), usize> = BTreeMap::new();
        let mut fingerprints: BTreeSet<[u8; 32]> = BTreeSet::new();
        let mut wanted = Vec::new();
        for id in ids {
            if id.restart != restart || !window.contains(&id.shift) {
                continue;
            }
            let watchers = watchers_by_shift
                .entry(id.shift)
                .or_insert_with(|| self.watchers_for(id.shift, settings));
            if !watchers.contains(&id.watcher) {
                continue;
            }
            let held = self
                .notes
                .get(&(restart, id.shift, *id.watcher))
                .map_or(&[][..], Vec::as_slice);
            if held
                .iter()
                .any(|note| note.fingerprint() == *id.fingerprint)
            {
                continue;
            }
            let count = asked.entry((id.shift, *id.watcher)).or_default();
            if held.len() + *count >= MOST_NOTES_FROM_ONE_WATCHER
                || !fingerprints.insert(*id.fingerprint)
            {
                continue;
            }
            *count += 1;
            wanted.push(*id.fingerprint);
        }
        wanted
    }

    pub fn take_restart(
        &mut self,
        restart: SignedRestart,
        state: &NetworkState,
        settings: &ListSettings,
    ) -> Result<Taken, MembershipError> {
        restart.check(state)?;
        if restart.payload().shift > self.now.saturating_add(1) {
            return Err(MembershipError::new(
                "a restart list is for a shift this peer's clock has not reached",
            ));
        }
        let newer = match &self.restart {
            Some(held) => {
                (restart.number(), std::cmp::Reverse(restart.fingerprint()))
                    > (held.number(), std::cmp::Reverse(held.fingerprint()))
            }
            None => true,
        };
        if !newer {
            return Ok(Taken::Held);
        }
        self.base_shift = restart.payload().shift;
        self.base = Some(restart.payload().ranking.clone());
        self.restart = Some(restart);
        self.fixed.clear();
        let now = self.now;
        self.advance(now, settings);
        Ok(Taken::Kept)
    }

    fn check_base(&self, shift: u64, ranking: &Ranking) -> Result<(), MembershipError> {
        ranking.check()?;
        if ranking.restart != self.restart_number() {
            return Err(MembershipError::new(
                "a handed list comes after a restart this peer does not hold",
            ));
        }
        if shift > self.now.saturating_add(1) {
            return Err(MembershipError::new(
                "a handed list is for a shift this peer's clock has not reached",
            ));
        }
        Ok(())
    }

    pub fn take_base(
        &mut self,
        wanted: &ListMark,
        shift: u64,
        ranking: Ranking,
        settings: &ListSettings,
    ) -> Result<(), MembershipError> {
        self.check_base(shift, &ranking)?;
        let handed = ListMark {
            restart: ranking.restart,
            shift,
            fingerprint: ByteArray::from(ranking.fingerprint()),
        };
        if handed != *wanted {
            return Err(MembershipError::new(
                "a handed list is not the one that was asked for",
            ));
        }
        self.base_shift = shift;
        self.base = Some(ranking);
        self.fixed.clear();
        let now = self.now;
        self.advance(now, settings);
        Ok(())
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        encode_cbor(&Saved {
            shift: self.base_shift,
            ranking: self.base.clone(),
            restart: self.restart.as_ref().map(|held| held.envelope().clone()),
            notes: self
                .notes
                .values()
                .flatten()
                .map(|note| note.envelope().clone())
                .collect(),
            fixed: self
                .fixed
                .iter()
                .map(|link| Kept {
                    shift: link.shift,
                    ranking: link.ranking.clone(),
                })
                .collect(),
        })
    }

    pub fn from_bytes(
        bytes: &[u8],
        now: u64,
        state: &NetworkState,
        settings: &ListSettings,
    ) -> Result<Lists, MembershipError> {
        let saved: Saved = decode_strict(bytes, MAX_SAVED_BYTES)?;
        let mut lists = Lists {
            now,
            ..Lists::default()
        };
        if let Some(envelope) = saved.restart {
            lists.take_restart(SignedRestart::from_envelope(envelope)?, state, settings)?;
        }
        if let Some(ranking) = saved.ranking {
            lists.check_base(saved.shift, &ranking)?;
            if lists
                .restart
                .as_ref()
                .is_some_and(|restart| saved.shift < restart.payload().shift)
            {
                return Err(MembershipError::new(
                    "a saved list is from before the restart list it follows",
                ));
            }
            lists.base_shift = saved.shift;
            lists.base = Some(ranking);
        }
        for kept in saved.fixed {
            if kept.shift >= lists.base_shift {
                return Err(MembershipError::new(
                    "a kept fixed list is not older than the base",
                ));
            }
            kept.ranking.check()?;
            if kept.ranking.restart != lists.restart_number()
                || lists
                    .restart
                    .as_ref()
                    .is_some_and(|restart| kept.shift < restart.payload().shift)
            {
                return Err(MembershipError::new(
                    "a kept fixed list comes from another restart",
                ));
            }
            lists.fixed.push(Link {
                shift: kept.shift,
                fingerprint: kept.ranking.fingerprint(),
                watchers: watchers(
                    kept.shift,
                    &kept.ranking.reliable(settings),
                    settings.watchers,
                ),
                ranking: kept.ranking,
                counted: 0,
                fixed: true,
            });
        }
        lists.advance(now, settings);
        let mut notes = Vec::new();
        for envelope in saved.notes {
            notes.push(SignedNote::from_envelope(envelope)?);
        }
        notes.sort_by_key(|note| note.payload().shift);
        let mut shift = None;
        for note in notes {
            if shift != Some(note.payload().shift) {
                shift = Some(note.payload().shift);
                lists.advance(now, settings);
            }
            let _ = lists.keep_note(note, state, settings);
        }
        lists.advance(now, settings);
        Ok(lists)
    }
}
