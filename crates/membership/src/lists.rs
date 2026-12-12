use std::collections::BTreeMap;

use minicbor::bytes::ByteArray;
use minicbor::{Decode, Encode};

use crate::keys::sha256;
use crate::list::{Counted, Ranking, two_thirds, watchers};
use crate::note::{SignedNote, SignedRestart};
use crate::state::NetworkState;
use crate::types::{ListSettings, MembershipError, SignedEnvelope, decode_strict, encode_cbor};

pub const KEPT_SHIFTS: u64 = 4;
const MOST_NOTES_FROM_ONE_WATCHER: usize = 2;
const MAX_SAVED_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(array)]
pub struct NoteId {
    #[n(0)]
    pub shift: u64,
    #[n(1)]
    pub watcher: ByteArray<32>,
    #[n(2)]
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Taken {
    Kept,
    Held,
}

#[derive(Default)]
pub struct Lists {
    base_shift: u64,
    base: Option<Ranking>,
    restart: Option<SignedRestart>,
    notes: BTreeMap<(u64, [u8; 32]), Vec<SignedNote>>,
    chain: Vec<Link>,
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
        self.now.saturating_sub(KEPT_SHIFTS)..=self.now + 1
    }

    pub fn advance(&mut self, now: u64, settings: &ListSettings) {
        self.now = now;
        let window = self.window();
        let Some(mut ranking) = self.base.clone() else {
            self.notes.retain(|(shift, _), _| window.contains(shift));
            self.chain.clear();
            return;
        };
        let first_note = self
            .notes
            .keys()
            .next()
            .map_or(u64::MAX, |(shift, _)| *shift);
        self.base_shift = self.base_shift.max(first_note.min(*window.start()));
        let mut chain = Vec::new();
        let last = self.base_shift.max(now);
        for shift in self.base_shift..=last {
            let fingerprint = ranking.fingerprint();
            let watchers = watchers(shift, &ranking.reliable(settings), settings.watchers);
            let counted: Vec<Counted<'_>> = watchers
                .iter()
                .filter_map(|watcher| match self.notes.get(&(shift, *watcher)) {
                    Some(held) if held.len() == 1 && *held[0].payload().list == fingerprint => {
                        Some(Counted {
                            watcher: *watcher,
                            seen: &held[0].payload().seen,
                        })
                    }
                    _ => None,
                })
                .collect();
            let steps = two_thirds(counted.len(), watchers.len());
            let next = (shift < last).then(|| {
                if steps {
                    ranking.next(&counted, settings)
                } else {
                    ranking.clone()
                }
            });
            let count = counted.len();
            chain.push(Link {
                shift,
                ranking,
                fingerprint,
                watchers,
                counted: count,
                fixed: shift == self.base_shift || steps,
            });
            match next {
                Some(next) => ranking = next,
                None => break,
            }
        }
        let newest_fixed = chain.iter().rposition(|link| link.fixed).unwrap_or(0);
        let kept_from = chain
            .iter()
            .position(|link| link.shift >= *window.start())
            .unwrap_or(chain.len() - 1);
        let base = newest_fixed.max(kept_from);
        chain.drain(..base);
        chain[0].fixed = true;
        self.base_shift = chain[0].shift;
        self.base = Some(chain[0].ranking.clone());
        self.chain = chain;
        self.notes.retain(|(shift, _), _| window.contains(shift));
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

    pub fn base_mark(&self) -> Option<ListMark> {
        self.chain.first().map(Lists::mark_of)
    }

    pub fn base(&self) -> Option<(u64, &Ranking)> {
        self.chain.first().map(|link| (link.shift, &link.ranking))
    }

    pub fn watchers_of(&self, shift: u64) -> Option<&[[u8; 32]]> {
        self.link(shift).map(|link| link.watchers.as_slice())
    }

    pub fn list_of(&self, shift: u64) -> Option<[u8; 32]> {
        self.link(shift).map(|link| link.fingerprint)
    }

    pub fn agrees(&self, mark: &ListMark) -> Option<bool> {
        if mark.restart != self.chain.first()?.ranking.restart {
            return None;
        }
        self.link(mark.shift)
            .map(|link| *mark.fingerprint == link.fingerprint)
    }

    pub fn most_disagree<'a>(&self, marks: impl IntoIterator<Item = &'a ListMark>) -> bool {
        let mut agree = 0;
        let mut disagree = 0;
        for mark in marks {
            match self.agrees(mark) {
                Some(true) => agree += 1,
                Some(false) => disagree += 1,
                None => {}
            }
        }
        disagree > agree
    }

    pub fn holds_note_from(&self, shift: u64, watcher: &[u8; 32]) -> bool {
        self.notes.contains_key(&(shift, *watcher))
    }

    pub fn take_note(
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
        if !self.window().contains(&payload.shift) || payload.shift < self.base_shift {
            return Err(MembershipError::new(
                "a note is for a shift this peer no longer works out",
            ));
        }
        let watcher = *payload.watcher;
        let is_watcher = match self.link(payload.shift) {
            Some(link) => link.watchers.contains(&watcher),
            None => self.chain.last().is_some_and(|link| {
                watchers(
                    payload.shift,
                    &link.ranking.reliable(settings),
                    settings.watchers,
                )
                .contains(&watcher)
            }),
        };
        if !is_watcher {
            return Err(MembershipError::new(
                "a note comes from a peer that is not a watcher of its shift",
            ));
        }
        let held = self.notes.entry((payload.shift, watcher)).or_default();
        if held
            .iter()
            .any(|kept| kept.fingerprint() == note.fingerprint())
        {
            return Ok(Taken::Held);
        }
        if held.len() >= MOST_NOTES_FROM_ONE_WATCHER {
            return Ok(Taken::Held);
        }
        held.push(note);
        let now = self.now;
        self.advance(now, settings);
        Ok(Taken::Kept)
    }

    pub fn note_ids(&self) -> Vec<NoteId> {
        self.notes
            .iter()
            .flat_map(|((shift, watcher), held)| {
                held.iter().map(move |note| NoteId {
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

    pub fn wanted(&self, ids: &[NoteId]) -> Vec<[u8; 32]> {
        ids.iter()
            .filter(|id| self.window().contains(&id.shift) && id.shift >= self.base_shift)
            .filter(|id| {
                self.notes.get(&(id.shift, *id.watcher)).is_none_or(|held| {
                    held.len() < MOST_NOTES_FROM_ONE_WATCHER
                        && held
                            .iter()
                            .all(|note| note.fingerprint() != *id.fingerprint)
                })
            })
            .map(|id| *id.fingerprint)
            .collect()
    }

    pub fn take_restart(
        &mut self,
        restart: SignedRestart,
        state: &NetworkState,
        settings: &ListSettings,
    ) -> Result<Taken, MembershipError> {
        restart.check(state)?;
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
        let now = self.now;
        self.advance(now, settings);
        Ok(Taken::Kept)
    }

    pub fn take_base(
        &mut self,
        shift: u64,
        ranking: Ranking,
        settings: &ListSettings,
    ) -> Result<(), MembershipError> {
        ranking.check()?;
        if ranking.restart != self.restart_number() {
            return Err(MembershipError::new(
                "a handed list comes after a restart this peer does not hold",
            ));
        }
        self.base_shift = shift;
        self.base = Some(ranking);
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
        })
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Lists, MembershipError> {
        let saved: Saved = decode_strict(bytes, MAX_SAVED_BYTES)?;
        let mut lists = Lists {
            base_shift: saved.shift,
            base: saved.ranking,
            restart: saved
                .restart
                .map(SignedRestart::from_envelope)
                .transpose()?,
            ..Lists::default()
        };
        for envelope in saved.notes {
            let note = SignedNote::from_envelope(envelope)?;
            let key = (note.payload().shift, *note.payload().watcher);
            lists.notes.entry(key).or_default().push(note);
        }
        Ok(lists)
    }
}
