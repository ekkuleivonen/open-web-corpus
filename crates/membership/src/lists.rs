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

fn one_voice_each<T: PartialEq>(voices: impl IntoIterator<Item = ([u8; 32], T)>) -> Vec<Option<T>> {
    let mut named: BTreeMap<[u8; 32], Option<T>> = BTreeMap::new();
    for (member, said) in voices {
        match named.entry(member) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(Some(said));
            }
            std::collections::btree_map::Entry::Occupied(mut entry) => {
                if entry.get().as_ref() != Some(&said) {
                    entry.insert(None);
                }
            }
        }
    }
    named.into_values().collect()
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
    made: u64,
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
    #[n(5)]
    made: u64,
    #[n(6)]
    handed: Option<u64>,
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
    base_made: u64,
    handed: Option<u64>,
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
            base_made: shift,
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
        let mut made = self.base_made;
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
                let carried = (shift < last).then(|| match stepped {
                    Some(stepped) => (stepped, shift + 1),
                    None => (ranking.clone(), made),
                });
                chain.push(Link {
                    shift,
                    ranking,
                    fingerprint,
                    watchers,
                    counted: count,
                    fixed: shift == self.base_shift || steps,
                    made,
                });
                match carried {
                    Some(carried) => (ranking, made) = carried,
                    None => break,
                }
            } else if let Some(stepped) = stepped {
                ranking = stepped;
                made = shift + 1;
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
        self.base_made = chain[0].made;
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

    fn fixed_link(&self, mark: &ListMark) -> Option<&Link> {
        self.fixed
            .iter()
            .chain(self.link(mark.shift))
            .find(|link| link.fixed && Lists::mark_of(link) == *mark)
    }

    pub fn fixed_ranking(&self, mark: &ListMark) -> Option<&Ranking> {
        self.fixed_link(mark).map(|link| &link.ranking)
    }

    pub fn fixed_made(&self, mark: &ListMark) -> Option<u64> {
        self.fixed_link(mark).map(|link| link.made)
    }

    pub fn take_fixed(
        &mut self,
        wanted: &ListMark,
        ranking: Ranking,
        settings: &ListSettings,
    ) -> Result<(), MembershipError> {
        let shift = wanted.shift;
        self.check_base(shift, &ranking)?;
        if !self.handed.is_some_and(|handed| shift < handed) || !self.window().contains(&shift) {
            return Err(MembershipError::new(
                "a fixed list is taken only for a kept shift before the list this peer was handed",
            ));
        }
        if self.fixed.iter().any(|link| link.shift == shift) {
            return Err(MembershipError::new(
                "this peer already holds a fixed list for that shift",
            ));
        }
        let fingerprint = ranking.fingerprint();
        if wanted.restart != ranking.restart || *wanted.fingerprint != fingerprint {
            return Err(MembershipError::new(
                "a handed fixed list is not the one that was asked for",
            ));
        }
        let watchers = watchers(shift, &ranking.reliable(settings), settings.watchers);
        let against = watchers
            .iter()
            .filter(|watcher| {
                self.notes
                    .get(&(self.restart_number(), shift, **watcher))
                    .is_some_and(|held| {
                        matches!(held.as_slice(), [note] if *note.payload().list != fingerprint)
                    })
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
            made: shift,
        });
        self.fixed.sort_by_key(|link| link.shift);
        Ok(())
    }

    pub fn fixed_to_take<'a>(
        &self,
        voices: impl IntoIterator<Item = ([u8; 32], &'a [ListMark])> + Clone,
    ) -> Vec<ListMark> {
        let Some(handed) = self.handed else {
            return Vec::new();
        };
        let restart = self.restart_number();
        let from = self
            .restart
            .as_ref()
            .map_or(0, |held| held.payload().shift)
            .max(*self.window().start());
        (from..handed)
            .rev()
            .filter_map(|shift| {
                if self.fixed.iter().any(|link| link.shift == shift) {
                    return None;
                }
                let named = one_voice_each(voices.clone().into_iter().map(|(member, marks)| {
                    (
                        member,
                        marks
                            .iter()
                            .find(|mark| mark.restart == restart && mark.shift == shift)
                            .copied(),
                    )
                }));
                let counting = named.len();
                let mut counts: BTreeMap<ListMark, usize> = BTreeMap::new();
                for mark in named.into_iter().flatten().flatten() {
                    *counts.entry(mark).or_default() += 1;
                }
                counts
                    .into_iter()
                    .find(|(_, count)| 2 * count > counting)
                    .map(|(mark, _)| mark)
            })
            .collect()
    }

    pub fn kept_from(&self) -> u64 {
        *self.window().start()
    }

    pub fn complete_from(&self) -> Option<u64> {
        self.base.as_ref()?;
        let first = self.kept_from();
        let handed = self.handed.unwrap_or(first);
        let missing = (first..handed)
            .rev()
            .find(|shift| !self.fixed.iter().any(|link| link.shift == *shift));
        Some(missing.map_or(first, |shift| shift + 1))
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

    fn last_made(&self) -> Option<u64> {
        self.chain.last().map(|link| link.made)
    }

    pub fn last_fixed_made(&self) -> Option<u64> {
        self.chain
            .iter()
            .rev()
            .find(|link| link.fixed)
            .map(|link| link.made)
    }

    pub fn list_to_take(
        &self,
        voices: impl IntoIterator<Item = ([u8; 32], Option<(ListMark, u64)>)>,
    ) -> Option<ListMark> {
        let own_made = self.last_made()?;
        let away = own_made < *self.window().start();
        let held: BTreeSet<[u8; 32]> = self
            .fixed
            .iter()
            .chain(&self.chain)
            .map(|link| link.fingerprint)
            .collect();
        let mut said_by: BTreeMap<[u8; 32], Vec<Option<(ListMark, u64)>>> = BTreeMap::new();
        for (member, said) in voices {
            said_by.entry(member).or_default().push(said);
        }
        let mut made_of: BTreeMap<ListMark, u64> = BTreeMap::new();
        let named: Vec<Option<ListMark>> = said_by
            .into_values()
            .map(|said| {
                let (mark, _) = said[0]?;
                let made = said
                    .iter()
                    .map(|one| {
                        one.filter(|(named, _)| *named == mark)
                            .map(|(_, made)| made)
                    })
                    .collect::<Option<Vec<u64>>>()?
                    .into_iter()
                    .min()?
                    .min(mark.shift);
                made_of
                    .entry(mark)
                    .and_modify(|least| *least = (*least).min(made))
                    .or_insert(made);
                Some(mark)
            })
            .collect();
        let counting = named.len() + 1;
        let mut counts: BTreeMap<ListMark, usize> = BTreeMap::new();
        for mark in named.into_iter().flatten() {
            if mark.restart == self.restart_number()
                && self.agrees(&mark) != Some(true)
                && !held.contains(&*mark.fingerprint)
            {
                *counts.entry(mark).or_default() += 1;
            }
        }
        counts
            .into_iter()
            .find(|(mark, count)| {
                2 * count > counting || (2 * count == counting && away && made_of[mark] > own_made)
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
        held.sort_by_key(SignedNote::fingerprint);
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
        self.base_made = restart.payload().shift;
        self.handed = None;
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
        if self
            .restart
            .as_ref()
            .is_some_and(|restart| shift < restart.payload().shift)
        {
            return Err(MembershipError::new(
                "a handed list is from before the restart list this peer holds",
            ));
        }
        Ok(())
    }

    pub fn take_base(
        &mut self,
        wanted: &ListMark,
        shift: u64,
        made: u64,
        ranking: Ranking,
        settings: &ListSettings,
    ) -> Result<(), MembershipError> {
        self.check_base(shift, &ranking)?;
        if made > shift {
            return Err(MembershipError::new(
                "a handed list says it was worked out after its own shift",
            ));
        }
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
        self.fixed = self
            .fixed
            .iter()
            .chain(&self.chain)
            .filter(|link| link.fixed && link.shift < shift)
            .cloned()
            .collect();
        self.base_shift = shift;
        self.base = Some(ranking);
        self.base_made = made;
        self.handed = Some(shift);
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
            made: self.base_made,
            handed: self.handed,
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
            if saved.made > saved.shift || saved.handed.is_some_and(|handed| handed > saved.shift) {
                return Err(MembershipError::new(
                    "a saved list was made or handed after its own shift",
                ));
            }
            lists.base_shift = saved.shift;
            lists.base = Some(ranking);
            lists.base_made = saved.made;
            lists.handed = saved.handed;
        }
        for kept in saved.fixed {
            if lists
                .fixed
                .last()
                .is_some_and(|before| before.shift >= kept.shift)
            {
                return Err(MembershipError::new(
                    "the saved fixed lists are not one for each shift in order",
                ));
            }
            if kept.shift >= lists.base_shift {
                return Err(MembershipError::new(
                    "a kept fixed list is not older than the base",
                ));
            }
            lists.check_base(kept.shift, &kept.ranking)?;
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
                made: kept.shift,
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
