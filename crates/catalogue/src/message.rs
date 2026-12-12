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
pub struct Held<'a> {
    pub fingerprint: [u8; 32],
    pub librarians: &'a [PeerId],
    pub fixed: bool,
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
        let held = self.lists.get(&name)?;
        if !held.fixed {
            return None;
        };
        Some(NamedList {
            name,
            fingerprint: held.fingerprint.into(),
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
    if !shelf.has_librarian
        && !shelf.lists.iter().any(|(&name, held)| {
            shelf.fixed(name).is_some()
                && (held.librarians.contains(&me) || held.librarians.contains(&from))
        })
    {
        return Err(Answer::NoLibrarian);
    }
    Ok(Checked {
        shelf: body.shelf,
        from,
        bytes: body.talk,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Mark;

    const FROM: PeerId = [1; 32];
    const TO: PeerId = [2; 32];
    const OTHER: PeerId = [3; 32];
    const NAME: ListName = ListName {
        restarts: 2,
        shift: 3,
    };

    fn shelf() -> ShelfLists<'static> {
        ShelfLists {
            lists: BTreeMap::from([(
                NAME,
                Held {
                    fingerprint: [7; 32],
                    librarians: &[FROM],
                    fixed: true,
                },
            )]),
            kept_from: NAME,
            running: None,
            has_librarian: false,
        }
    }

    fn ask() -> Vec<u8> {
        minicbor::to_vec(Talk {
            from: FROM.into(),
            to: TO.into(),
            list: NAME,
            mark: Mark::AskCopy,
            message: Vec::new().into(),
            copy: None,
            first: false,
        })
        .unwrap()
    }

    fn body() -> Vec<u8> {
        shelf().wrap("", &ask()).unwrap()
    }

    fn receive<'a>(bytes: &'a [u8], lists: ShelfLists<'_>) -> Result<Checked<'a>, Answer> {
        check(TO, FROM, bytes, &Settings::default(), |name| {
            name.is_empty().then_some(lists)
        })
    }

    #[test]
    fn the_connection_must_prove_the_sender() {
        assert_eq!(
            check(TO, OTHER, &body(), &Settings::default(), |_| Some(shelf())),
            Err(Answer::WrongSender)
        );
    }

    #[test]
    fn a_message_for_another_peer_is_not_handed_on() {
        assert_eq!(
            check(
                OTHER,
                FROM,
                &body(),
                &Settings::default(),
                |_| Some(shelf())
            ),
            Err(Answer::WrongPeer)
        );
    }

    #[test]
    fn a_shelf_missing_from_the_map_is_not_the_whole_row() {
        let bytes = shelf().wrap("org.example", &ask()).unwrap();
        assert_eq!(receive(&bytes, shelf()), Err(Answer::UnknownShelf));
    }

    #[test]
    fn a_matching_list_not_yet_fixed_neither_counts_nor_goes_in_the_answer() {
        let mut lists = shelf();
        lists.lists.get_mut(&NAME).unwrap().fixed = false;
        let earlier = ListName { shift: 2, ..NAME };
        lists.kept_from = earlier;
        lists.lists.insert(
            earlier,
            Held {
                fingerprint: [8; 32],
                librarians: &[FROM],
                fixed: true,
            },
        );
        let last = NamedList {
            name: earlier,
            fingerprint: [8; 32].into(),
        };
        assert_eq!(
            receive(&body(), lists),
            Err(Answer::ListNotHeld(Some(last)))
        );
    }

    #[test]
    fn only_the_running_catalogues_list_survives_the_kept_shifts() {
        let mut lists = shelf();
        lists.kept_from.shift += 1;
        lists.running = Some(NAME);
        let bytes = lists.wrap("", &ask()).unwrap();
        assert_eq!(receive(&bytes, lists).unwrap().bytes, ask());
        let mut forgotten = shelf();
        forgotten.kept_from.shift += 1;
        assert_eq!(receive(&bytes, forgotten), Err(Answer::ListNotHeld(None)));
    }

    #[test]
    fn an_ask_can_reach_a_peer_without_a_librarian_only_from_a_known_librarian() {
        let mut lists = shelf();
        lists.lists.get_mut(&NAME).unwrap().librarians = &[OTHER];
        for (shift, fixed) in [(NAME.shift - 1, true), (NAME.shift + 1, false)] {
            lists.lists.insert(
                ListName { shift, ..NAME },
                Held {
                    fingerprint: [9; 32],
                    librarians: &[FROM],
                    fixed,
                },
            );
        }
        assert_eq!(receive(&body(), lists), Err(Answer::NoLibrarian));
        assert_eq!(receive(&body(), shelf()).unwrap().from, FROM);
    }

    #[test]
    fn both_layers_must_end_with_the_message_before_looking_up_a_shelf() {
        let mut bytes = body();
        let unreadable = |bytes: &[u8]| {
            assert_eq!(
                check(TO, FROM, bytes, &Settings::default(), |_| panic!(
                    "looked up a shelf"
                )),
                Err(Answer::Unreadable)
            );
        };
        unreadable(&bytes[..bytes.len() - 1]);
        bytes.push(0);
        unreadable(&bytes);
        let mut talk = ask();
        talk.push(0);
        unreadable(
            &minicbor::to_vec(Body {
                shelf: "",
                fingerprint: [7; 32].into(),
                talk: talk.as_slice().into(),
            })
            .unwrap(),
        );
    }

    #[test]
    fn a_talk_too_large_is_refused_before_looking_up_a_shelf() {
        let mut talk: Talk = read(&ask()).unwrap();
        talk.message = vec![0; MOST_AROUND_A_MESSAGE].into();
        let bytes = shelf().wrap("", &minicbor::to_vec(talk).unwrap()).unwrap();
        let settings = Settings {
            most_talk: 1,
            ..Settings::default()
        };
        assert_eq!(
            check(TO, FROM, &bytes, &settings, |_| panic!("looked up a shelf")),
            Err(Answer::TooLarge)
        );
    }
}
