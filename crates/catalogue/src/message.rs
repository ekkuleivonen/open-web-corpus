use std::collections::BTreeMap;

use minicbor::bytes::{ByteArray, ByteSlice};
use minicbor::{Decode, Decoder, Encode};

use crate::{ListName, MOST_AROUND_A_MESSAGE, PeerId, Settings, Talk};

pub const LIBRARIAN_MESSAGE: u32 = 1;

#[derive(Encode, Decode)]
pub(crate) struct Body<'a> {
    #[b(0)]
    pub shelf: &'a str,
    #[n(1)]
    pub fingerprint: ByteArray<32>,
    #[b(2)]
    pub talk: &'a ByteSlice,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub struct NamedList {
    #[n(0)]
    pub name: ListName,
    #[n(1)]
    pub fingerprint: ByteArray<32>,
}

#[derive(Debug, PartialEq, Eq, Encode, Decode)]
pub enum Answer {
    #[n(0)]
    Taken,
    #[n(1)]
    Unreadable,
    #[n(2)]
    TooLarge,
    #[n(3)]
    WrongSender,
    #[n(4)]
    WrongPeer,
    #[n(5)]
    UnknownShelf,
    #[n(6)]
    ListNotHeld(#[n(0)] Option<NamedList>),
    #[n(7)]
    NoLibrarian,
}

#[derive(Clone, Copy)]
pub enum Held<'a> {
    NotFixed,
    Fixed {
        fingerprint: [u8; 32],
        librarians: &'a [PeerId],
    },
}

pub struct ShelfLists<'a> {
    pub lists: BTreeMap<ListName, Held<'a>>,
    pub kept_from: ListName,
    pub running: Option<ListName>,
    pub has_librarian: bool,
}

impl ShelfLists<'_> {
    fn fixed(&self, name: ListName) -> Option<NamedList> {
        if name < self.kept_from && self.running != Some(name) {
            return None;
        }
        let Held::Fixed { fingerprint, .. } = self.lists.get(&name)? else {
            return None;
        };
        Some(NamedList {
            name,
            fingerprint: (*fingerprint).into(),
        })
    }

    pub fn wrap(&self, shelf: &str, bytes: &[u8]) -> Option<Vec<u8>> {
        let talk: Talk = read(bytes)?;
        let list = self.fixed(talk.list)?;
        Some(
            minicbor::to_vec(Body {
                shelf,
                fingerprint: list.fingerprint,
                talk: bytes.into(),
            })
            .expect("a librarian's message encodes"),
        )
    }
}

fn read<'a, T: Decode<'a, ()>>(bytes: &'a [u8]) -> Option<T> {
    let mut decoder = Decoder::new(bytes);
    let value = decoder.decode().ok()?;
    (decoder.position() == bytes.len()).then_some(value)
}

#[derive(Debug, PartialEq, Eq)]
pub struct Checked<'a> {
    pub shelf: &'a str,
    pub from: PeerId,
    pub bytes: &'a [u8],
}

pub fn check<'a, 's>(
    me: PeerId,
    from: PeerId,
    bytes: &'a [u8],
    settings: &Settings,
    known: impl FnOnce(&str) -> Option<ShelfLists<'s>>,
) -> Result<Checked<'a>, Answer> {
    let body: Body = read(bytes).ok_or(Answer::Unreadable)?;
    if body.talk.len() > settings.most_talk + MOST_AROUND_A_MESSAGE {
        return Err(Answer::TooLarge);
    }
    let talk: Talk = read(body.talk).ok_or(Answer::Unreadable)?;
    if *talk.from != from {
        return Err(Answer::WrongSender);
    }
    if *talk.to != me {
        return Err(Answer::WrongPeer);
    }
    let shelf = known(body.shelf).ok_or(Answer::UnknownShelf)?;
    if shelf
        .fixed(talk.list)
        .is_none_or(|list| list.fingerprint != body.fingerprint)
    {
        let last = shelf.lists.keys().rev().find_map(|name| shelf.fixed(*name));
        return Err(Answer::ListNotHeld(last));
    }
    if !shelf.has_librarian && !shelf.lists.iter().any(|(&name, held)| {
        matches!(held, Held::Fixed { librarians, .. } if shelf.fixed(name).is_some() && (librarians.contains(&me) || librarians.contains(&from)))
    }) {
        return Err(Answer::NoLibrarian);
    }
    Ok(Checked {
        shelf: body.shelf,
        from,
        bytes: body.talk,
    })
}
