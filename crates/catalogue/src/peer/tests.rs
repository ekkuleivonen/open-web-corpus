use super::*;
use crate::disk::PretendDisk;
use crate::pretend::librarian_id as id;
use crate::{FixedList, ListName, Mark, Talk, first_list};

fn fixed(shift: u64, peers: &[usize]) -> FixedList {
    let mut list = first_list(&peers.iter().copied().map(id).collect::<Vec<_>>());
    list.name.shift = shift;
    list.fingerprint = [shift as u8; 32];
    list
}

fn held(fixed: &[FixedList]) -> Lists {
    Lists {
        fixed: fixed.to_vec(),
        complete_from: Some(ListName::default()),
        kept_from: ListName::default(),
    }
}

fn ask(from: usize, to: usize, list: &FixedList) -> Vec<u8> {
    let mut peer = peer(from);
    peer.lists = held(std::slice::from_ref(list));
    let talk = Talk {
        from: id(from).into(),
        to: id(to).into(),
        list: list.name,
        mark: Mark::AskCopy,
        message: Vec::new().into(),
        copy: None,
        first: false,
    };
    peer.held()
        .wrap("", &minicbor::to_vec(talk).unwrap())
        .unwrap()
}

fn peer(index: usize) -> PeerShelf<PretendDisk> {
    PeerShelf::new(id(index), 17, Settings::default(), 1 << 20)
}

fn empty() -> Result<PretendDisk, DiskFailed> {
    Ok(PretendDisk::new())
}

#[test]
fn only_a_checked_ask_opens_an_old_librarians_folder() {
    let mut shelf = peer(0);
    let list = fixed(2, &[1]);
    let stale = fixed(1, &[2]);
    let mut lists = held(&[stale, list.clone()]);
    lists.kept_from = list.name;
    shelf
        .update(0, lists, false, || panic!("opened on a stale list"))
        .unwrap();
    let body = ask(1, 0, &list);
    for (sender, bytes, why) in [
        (2, &body, Answer::WrongSender),
        (2, &ask(2, 0, &list), Answer::NoLibrarian),
    ] {
        assert_eq!(
            shelf
                .take(1, id(sender), bytes, || panic!(
                    "opened on a refused message"
                ))
                .unwrap(),
            (why, vec![])
        );
    }
    assert!(shelf.librarian().is_none());
    let (answer, requests) = shelf.take(2, id(1), &body, empty).unwrap();
    assert_eq!(answer, Answer::Taken);
    assert_eq!(requests.len(), 1);
    assert_eq!(
        shelf.librarian().unwrap().disk().load().acts_from,
        Some(list.name)
    );
}

#[test]
fn a_running_catalogue_keeps_its_fingerprint_until_it_stops_even_across_a_crash() {
    let original = fixed(1, &[0, 1]);
    let mut other = fixed(1, &[1, 2]);
    other.fingerprint = [33; 32];
    let later = fixed(2, &[1, 2]);
    let mut shelf = peer(0);
    shelf
        .update(0, held(&[original.clone()]), false, empty)
        .unwrap();
    let mut disk = shelf.into_disk().unwrap();
    disk.crash(false);
    let mut shelf = peer(0);
    shelf
        .update(1, Lists::default(), true, || Ok(disk))
        .unwrap();
    let ask_original = ask(1, 0, &original);
    assert_eq!(
        shelf.take(2, id(1), &ask_original, empty).unwrap().1.len(),
        1
    );
    shelf
        .update(3, held(&[other.clone()]), false, empty)
        .unwrap();
    let ask_other = ask(1, 0, &other);
    assert!(matches!(
        shelf.take(4, id(1), &ask_other, empty).unwrap().0,
        Answer::ListNotHeld(_)
    ));
    assert_eq!(
        shelf.take(5, id(1), &ask_original, empty).unwrap().1.len(),
        1
    );
    shelf
        .update(6, held(&[other.clone(), later.clone()]), false, empty)
        .unwrap();
    let librarian = shelf.librarian().unwrap();
    assert_eq!(librarian.disk().load().acts_from, Some(later.name));
    assert_eq!(librarian.lists().next(), Some(&other));
    assert!(matches!(
        shelf.take(7, id(1), &ask_original, empty).unwrap().0,
        Answer::ListNotHeld(_)
    ));
}

#[test]
fn no_answer_does_not_repeat_work_and_only_a_failed_connection_delays_new_work() {
    let mut calls = Calls::default();
    assert!(calls.send(0, id(1)));
    assert_eq!(calls.result(1, id(1), ResultOfCall::NoAnswer), None);
    assert!(calls.send(2, id(1)));
    assert_eq!(
        calls.result(3, id(1), ResultOfCall::NotConnected),
        Some(Next::Reach)
    );
    assert_eq!(calls.result(4, id(1), ResultOfCall::NotConnected), None);
    calls.reached(5, id(1), false);
    assert!(!calls.send(100, id(1)));
    assert!(calls.send(100, id(2)));
    assert!(calls.send(5_000, id(1)));
}

#[test]
fn no_taken_answer_or_message_escapes_a_failed_stop() {
    let list = fixed(1, &[1]);
    let mut shelf = peer(0);
    shelf
        .update(0, held(std::slice::from_ref(&list)), false, empty)
        .unwrap();
    let mut disk = PretendDisk::new();
    disk.break_next_save();
    assert!(
        shelf
            .take(1, id(1), &ask(1, 0, &list), || Ok(disk))
            .is_err()
    );
}
