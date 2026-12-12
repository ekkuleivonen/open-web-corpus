use std::collections::{BTreeMap, BTreeSet};

use owc_catalogue::disk::{Disk, PretendDisk};
use owc_catalogue::pretend::librarian_id;
use owc_catalogue::{
    Answer, CrawlRequest, FixedList, Input, Librarian, ListName, Mark, Out, PeerId, Settings,
    Shelf, Talk, Time, first_list,
};

const MEMBER: PeerId = [41; 32];

struct Mail {
    from: usize,
    to: usize,
    bytes: Vec<u8>,
}

struct Desk {
    librarians: BTreeMap<usize, Librarian<PretendDisk>>,
    disks: BTreeMap<usize, PretendDisk>,
    lists: Vec<FixedList>,
    now: Time,
    mail: Vec<Mail>,
    answers: Vec<(usize, PeerId, Answer)>,
    cut: BTreeSet<(usize, usize)>,
    settings: Settings,
}

fn mark(bytes: &[u8]) -> Mark {
    minicbor::decode::<Talk>(bytes).expect("a talk").mark
}

fn list_of(bytes: &[u8]) -> ListName {
    minicbor::decode::<Talk>(bytes).expect("a talk").list
}

impl Desk {
    fn new(first: &[usize]) -> Desk {
        let settings = Settings {
            election_ticks: 20,
            heartbeat_ticks: 4,
            piece: 256,
            ..Settings::default()
        };
        let line: Vec<PeerId> = first.iter().map(|index| librarian_id(*index)).collect();
        let mut desk = Desk {
            librarians: BTreeMap::new(),
            disks: BTreeMap::new(),
            lists: vec![first_list(&line)],
            now: 0,
            mail: Vec::new(),
            answers: Vec::new(),
            cut: BTreeSet::new(),
            settings,
        };
        for index in first {
            desk.start(*index, &[ListName::default()]);
        }
        desk
    }

    fn list(&mut self, librarians: &[usize], left_out: &[usize]) -> FixedList {
        let list = FixedList {
            name: ListName {
                restarts: 0,
                shift: self.lists.len() as u64,
            },
            librarians: librarians
                .iter()
                .map(|index| librarian_id(*index))
                .collect(),
            reliable: (0..10)
                .filter(|index| !left_out.contains(index))
                .map(librarian_id)
                .collect(),
        };
        self.lists.push(list.clone());
        list
    }

    fn start(&mut self, index: usize, names: &[ListName]) {
        let disk = self.disks.remove(&index).unwrap_or_default();
        let lists = self
            .lists
            .iter()
            .filter(|list| names.contains(&list.name))
            .cloned()
            .collect();
        let librarian = Librarian::start(
            librarian_id(index),
            Shelf::whole_row(),
            self.settings.clone(),
            disk,
            index as u64 + 1,
            self.now,
            lists,
        )
        .expect("starts");
        self.librarians.insert(index, librarian);
    }

    fn kill(&mut self, index: usize) {
        if let Some(librarian) = self.librarians.remove(&index) {
            let mut disk = librarian.into_disk();
            disk.crash(false);
            self.disks.insert(index, disk);
        }
        self.mail
            .retain(|mail| mail.from != index && mail.to != index);
    }

    fn learn(&mut self, index: usize, list: &FixedList) {
        let now = self.now;
        if let Some(librarian) = self.librarians.get_mut(&index) {
            let outs = librarian.learn(now, list.clone());
            self.post(index, outs);
        }
    }

    fn post(&mut self, from: usize, outs: Vec<Out>) {
        for out in outs {
            match out {
                Out::Talk { to, bytes } => {
                    let to = (0..10)
                        .find(|index| librarian_id(*index) == to)
                        .expect("a librarian");
                    self.mail.push(Mail { from, to, bytes });
                }
                Out::Answer { to, answer } => self.answers.push((from, to, answer)),
            }
        }
    }

    fn deliver_where(&mut self, hold: impl Fn(&Mail) -> bool) -> Vec<Mail> {
        let mut held = Vec::new();
        for _ in 0..200 {
            let mail = std::mem::take(&mut self.mail);
            if mail.is_empty() {
                break;
            }
            for one in mail {
                if self.cut.contains(&(one.from, one.to)) || !self.librarians.contains_key(&one.to)
                {
                    continue;
                }
                if hold(&one) {
                    held.push(one);
                    continue;
                }
                self.hand(one);
            }
        }
        held
    }

    fn hand(&mut self, one: Mail) {
        let now = self.now;
        let librarian = self.librarians.get_mut(&one.to).expect("checked");
        let outs = librarian.talk(now, librarian_id(one.from), &one.bytes);
        self.post(one.to, outs);
    }

    fn deliver(&mut self) {
        self.deliver_where(|_| false);
    }

    fn pass(&mut self, length: Time) {
        for _ in 0..length / 100 {
            self.now += 100;
            let now = self.now;
            let indexes: Vec<usize> = self.librarians.keys().copied().collect();
            for index in indexes {
                let outs = self.librarians.get_mut(&index).expect("running").tick(now);
                self.post(index, outs);
            }
            self.deliver();
        }
    }

    fn active(&self) -> Option<usize> {
        self.librarians
            .iter()
            .filter(|(_, librarian)| librarian.is_active())
            .max_by_key(|(_, librarian)| (librarian.name(), librarian.term()))
            .map(|(index, _)| *index)
    }

    fn cut_between(&mut self, one: &[usize], other: &[usize]) {
        for a in one {
            for b in other {
                self.cut.insert((*a, *b));
                self.cut.insert((*b, *a));
            }
        }
    }

    fn request(&mut self, index: usize, id: &str) {
        let request = CrawlRequest {
            id: id.to_owned(),
            pattern: "example.com/*".to_owned(),
            from: None,
            limit: None,
            member: MEMBER.into(),
            requested_at: 0,
        };
        let bytes = minicbor::to_vec(Input::Request(request)).expect("encodes");
        let now = self.now;
        let outs = self
            .librarians
            .get_mut(&index)
            .expect("running")
            .input(now, MEMBER, &bytes);
        self.post(index, outs);
    }

    fn receipts_from(&self, index: usize) -> usize {
        self.answers
            .iter()
            .filter(|(from, _, answer)| *from == index && matches!(answer, Answer::Receipt { .. }))
            .count()
    }

    fn holds_request(&self, index: usize, id: &str) -> bool {
        self.librarians[&index]
            .catalogue()
            .is_some_and(|catalogue| catalogue.crawl_of_request(id).is_some())
    }

    fn refused(&self, index: usize, why: &str) -> u64 {
        self.librarians[&index]
            .counts()
            .refused
            .get(why)
            .copied()
            .unwrap_or(0)
    }
}

fn carries_entries(bytes: &[u8]) -> bool {
    use prost::Message as _;
    let talk: Talk = minicbor::decode(bytes).expect("a talk");
    talk.mark == Mark::No
        && raft::eraftpb::Message::decode(talk.message.as_slice())
            .is_ok_and(|message| !message.entries.is_empty())
}

fn carries_first(bytes: &[u8]) -> bool {
    use prost::Message as _;
    let talk: Talk = minicbor::decode(bytes).expect("a talk");
    if talk.mark != Mark::No {
        return false;
    }
    raft::eraftpb::Message::decode(talk.message.as_slice()).is_ok_and(|message| {
        message
            .entries
            .iter()
            .any(|entry| owc_catalogue::running::is_first_change(&entry.data))
    })
}

fn elected(desk: &mut Desk, name: ListName) -> usize {
    for _ in 0..600 {
        desk.pass(100);
        if let Some(active) = desk.active()
            && desk.librarians[&active].name() == Some(name)
            && desk.librarians[&active].catalogue().is_some()
        {
            return active;
        }
    }
    panic!("nobody became active under {name}");
}

#[test]
fn a_librarian_asked_for_a_later_list_while_it_held_no_catalogue_never_joins_the_older_one() {
    let mut desk = Desk::new(&[0, 1, 2]);
    desk.kill(2);
    desk.disks.insert(2, PretendDisk::new());
    let old = elected(&mut desk, ListName::default());
    desk.request(old, "a");
    desk.pass(1_000);
    assert_eq!(desk.receipts_from(old), 1);
    let later = desk.list(&[3, 4, 5], &[]);
    desk.cut_between(&[0, 1], &[2, 3, 4, 5]);
    desk.start(2, &[ListName::default()]);
    desk.pass(1_000);
    desk.learn(2, &later);
    for index in [3, 4, 5] {
        desk.start(index, &[ListName::default(), later.name]);
    }
    desk.pass(5_000);
    assert_eq!(desk.librarians[&2].acts_from(), Some(later.name));
    assert_eq!(desk.librarians[&2].name(), None);
    desk.kill(2);
    desk.start(2, &[ListName::default()]);
    let other = 1 - old;
    desk.kill(other);
    desk.cut.clear();
    desk.cut_between(&[old], &[3, 4, 5]);
    desk.request(old, "b");
    desk.pass(10_000);
    assert_eq!(
        desk.receipts_from(old),
        1,
        "the old one acted with the one it asked"
    );
    assert!(desk.refused(2, "older list") > 0);
    assert_eq!(desk.librarians[&2].name(), None);
}

#[test]
fn a_late_or_repeated_ask_naming_the_list_already_started_stops_nothing() {
    let mut desk = Desk::new(&[0, 1, 2]);
    let old = elected(&mut desk, ListName::default());
    desk.request(old, "a");
    desk.pass(1_000);
    let later = desk.list(&[0, 1, 3], &[]);
    desk.start(3, &[ListName::default(), later.name]);
    for index in [0, 1, 2] {
        desk.learn(index, &later);
    }
    let asks = desk.deliver_where(|mail| mail.from == 3 && mark(&mail.bytes) == Mark::AskCopy);
    let again: Vec<Mail> = asks
        .iter()
        .map(|mail| Mail {
            from: mail.from,
            to: mail.to,
            bytes: mail.bytes.clone(),
        })
        .collect();
    for mail in asks {
        desk.hand(mail);
    }
    let active = elected(&mut desk, later.name);
    desk.pass(2_000);
    let before: Vec<_> = [0, 1, 3]
        .iter()
        .map(|index| {
            let librarian = &desk.librarians[index];
            (
                librarian.acts_from(),
                librarian.name(),
                librarian.holds_first(),
                librarian.counts().stops,
            )
        })
        .collect();
    for mail in again {
        assert_eq!(list_of(&mail.bytes), later.name);
        desk.hand(mail);
        desk.hand(Mail {
            from: 3,
            to: active,
            bytes: desk_ask(later.name, active),
        });
    }
    desk.deliver();
    let after: Vec<_> = [0, 1, 3]
        .iter()
        .map(|index| {
            let librarian = &desk.librarians[index];
            (
                librarian.acts_from(),
                librarian.name(),
                librarian.holds_first(),
                librarian.counts().stops,
            )
        })
        .collect();
    assert_eq!(before, after);
    assert!(desk.librarians[&active].is_active());
    desk.request(active, "b");
    desk.pass(1_000);
    assert!(desk.holds_request(active, "a") && desk.holds_request(active, "b"));
}

fn desk_ask(list: ListName, to: usize) -> Vec<u8> {
    minicbor::to_vec(Talk {
        from: librarian_id(3).into(),
        to: librarian_id(to).into(),
        mark: Mark::AskCopy,
        message: Vec::new().into(),
        list,
        copy: None,
        first: false,
    })
    .expect("encodes")
}

fn committed_firsts(desk: &Desk, name: ListName) -> BTreeSet<(u64, Vec<u8>)> {
    desk.librarians
        .values()
        .filter(|librarian| librarian.name() == Some(name))
        .flat_map(|librarian| {
            let saved = librarian.disk().load();
            saved
                .entries
                .into_iter()
                .filter(move |entry| entry.index <= saved.hard.commit)
                .filter(|entry| owc_catalogue::running::is_first_change(&entry.data))
                .map(|entry| (entry.index, entry.data))
        })
        .collect()
}

#[test]
fn a_new_librarian_that_dies_right_after_writing_the_first_change_leaves_one_first_change() {
    for seed in 0..3 {
        let mut desk = Desk::new(&[0, 1, 2]);
        desk.settings.election_ticks = 20 + seed;
        let old = elected(&mut desk, ListName::default());
        desk.request(old, "a");
        desk.pass(1_000);
        let later = desk.list(&[3, 4, 5], &[]);
        for index in [3, 4, 5] {
            desk.start(index, &[ListName::default(), later.name]);
        }
        for index in [0, 1, 2] {
            desk.learn(index, &later);
        }
        let mut killed = None;
        for _ in 0..600 {
            desk.now += 100;
            let now = desk.now;
            let indexes: Vec<usize> = desk.librarians.keys().copied().collect();
            for index in indexes {
                let outs = desk.librarians.get_mut(&index).expect("running").tick(now);
                desk.post(index, outs);
            }
            let first = desk.deliver_where(|mail| carries_first(&mail.bytes));
            if killed.is_none()
                && let Some(mail) = first.first()
            {
                killed = Some(mail.from);
                desk.kill(mail.from);
                continue;
            }
            for mail in first {
                desk.hand(mail);
            }
            desk.deliver();
        }
        let killed = killed.expect("a first change was sent");
        desk.start(killed, &[ListName::default(), later.name]);
        desk.pass(5_000);
        let active = desk.active().expect("an active librarian");
        assert_eq!(desk.librarians[&active].name(), Some(later.name));
        assert_eq!(committed_firsts(&desk, later.name).len(), 1);
        let catalogue = desk.librarians[&active].catalogue().cloned();
        for index in [3, 4, 5] {
            assert_eq!(desk.librarians[&index].catalogue().cloned(), catalogue);
        }
        assert!(desk.holds_request(active, "a"));
    }
}

#[test]
fn an_old_librarian_that_offers_the_newest_copy_and_dies_before_sending_it_holds_nothing_up() {
    let mut desk = Desk::new(&[0, 1, 2]);
    let old = elected(&mut desk, ListName::default());
    desk.request(old, "a");
    desk.pass(1_000);
    let others: Vec<usize> = [0, 1, 2]
        .into_iter()
        .filter(|index| *index != old)
        .collect();
    desk.request(old, "b");
    let held = desk.deliver_where(|mail| mail.from == old && carries_entries(&mail.bytes));
    assert!(!held.is_empty());
    desk.cut_between(&[old], &others);
    let later = desk.list(&[3, 4, 5], &[]);
    for index in [3, 4, 5] {
        desk.start(index, &[ListName::default(), later.name]);
    }
    for index in [0, 1, 2] {
        desk.learn(index, &later);
    }
    let mut died = false;
    for _ in 0..200 {
        desk.now += 100;
        let now = desk.now;
        let indexes: Vec<usize> = desk.librarians.keys().copied().collect();
        for index in indexes {
            let outs = desk.librarians.get_mut(&index).expect("running").tick(now);
            desk.post(index, outs);
        }
        let wanted = desk.deliver_where(|mail| {
            mail.to == old && matches!(mark(&mail.bytes), Mark::WantPiece { .. })
        });
        if !wanted.is_empty() && !died {
            died = true;
            desk.kill(old);
        }
        if died && desk.active().is_some() {
            break;
        }
    }
    assert!(died, "nobody asked the old one for its newer copy");
    let active = elected(&mut desk, later.name);
    assert!(desk.now < 60_000, "waited {} ms", desk.now);
    assert!(desk.holds_request(active, "a"));
    assert!(!desk.holds_request(active, "b"));
    assert_eq!(desk.receipts_from(old), 1);
}

#[test]
fn the_new_ones_wait_for_an_old_one_the_list_still_names_and_go_on_without_those_it_leaves_out() {
    for (left_out, goes_on) in [(&[1][..], false), (&[1, 2][..], true)] {
        let mut desk = Desk::new(&[0, 1, 2]);
        let old = elected(&mut desk, ListName::default());
        desk.request(old, "a");
        desk.pass(1_000);
        let lost: Vec<usize> = [1, 2].to_vec();
        for index in &lost {
            desk.kill(*index);
        }
        let later = desk.list(&[3, 4, 5], left_out);
        for index in [3, 4, 5] {
            desk.start(index, &[ListName::default(), later.name]);
        }
        if desk.librarians.contains_key(&0) {
            desk.learn(0, &later);
        }
        desk.pass(320_000);
        let started = desk
            .active()
            .is_some_and(|active| desk.librarians[&active].name() == Some(later.name));
        assert_eq!(started, goes_on, "left out {left_out:?}");
        if !goes_on {
            desk.start(2, &[ListName::default(), later.name]);
            elected(&mut desk, later.name);
        }
        let active = desk.active().expect("active");
        assert!(desk.holds_request(active, "a"), "left out {left_out:?}");
        let went_on: u64 = [3, 4, 5]
            .iter()
            .map(|index| desk.librarians[index].counts().went_on_without)
            .sum();
        assert_eq!(went_on > 0, goes_on);
    }
}

#[test]
fn after_the_wait_a_librarian_with_a_copy_never_votes_for_one_with_none() {
    for seed in 0..8 {
        let mut desk = Desk::new(&[0, 1, 2]);
        desk.settings.election_ticks = 20 + seed;
        let old = elected(&mut desk, ListName::default());
        desk.request(old, "a");
        desk.pass(1_000);
        let survivor = old;
        for index in [0, 1, 2] {
            if index != survivor {
                desk.kill(index);
            }
        }
        let later = desk.list(&[3, 4, 5], &[0, 1, 2]);
        desk.cut_between(&[survivor], &[4]);
        for index in [3, 4] {
            desk.start(index, &[ListName::default(), later.name]);
        }
        desk.learn(survivor, &later);
        desk.pass(330_000);
        let active = desk.active().expect("an active librarian");
        assert!(desk.holds_request(active, "a"), "seed {seed}");
    }
}

#[test]
fn a_librarian_voted_in_keeps_the_copy_its_first_change_names_when_a_newer_one_arrives() {
    let mut desk = Desk::new(&[0, 1, 2]);
    let old = elected(&mut desk, ListName::default());
    desk.request(old, "a");
    desk.pass(1_000);
    let others: Vec<usize> = [0, 1, 2]
        .into_iter()
        .filter(|index| *index != old)
        .collect();
    desk.request(old, "b");
    desk.deliver_where(|mail| mail.from == old && carries_entries(&mail.bytes));
    desk.cut_between(&[old], &others);
    let later = desk.list(&[3, 4], &[]);
    for index in [3, 4] {
        desk.start(index, &[ListName::default(), later.name]);
    }
    for index in [0, 1, 2] {
        desk.learn(index, &later);
    }
    let mut from_old = Vec::new();
    let mut pieces = Vec::new();
    let mut released = false;
    let mut first = None;
    for _ in 0..600 {
        desk.now += 100;
        let now = desk.now;
        let indexes: Vec<usize> = desk.librarians.keys().copied().collect();
        for index in indexes {
            let outs = desk.librarians.get_mut(&index).expect("running").tick(now);
            desk.post(index, outs);
        }
        let ready = [3, 4]
            .iter()
            .any(|index| desk.librarians[index].is_ready(now));
        if ready && !released {
            released = true;
            for mail in std::mem::take(&mut from_old) {
                desk.hand(mail);
            }
        }
        let held = desk.deliver_where(|mail| {
            mail.from == old && (!released || matches!(mark(&mail.bytes), Mark::Piece { .. }))
        });
        for mail in held {
            if released {
                pieces.push(mail);
            } else {
                from_old.push(mail);
            }
        }
        if first.is_none()
            && let Some(active) = desk.active()
            && desk.librarians[&active].name() == Some(later.name)
            && desk.librarians[&active].holds_first()
        {
            first = Some((active, desk.librarians[&active].copy_order()));
            break;
        }
    }
    let (active, order) = first.expect("one was voted in");
    assert!(!pieces.is_empty(), "the newer copy was not being taken");
    for mail in pieces {
        desk.hand(mail);
    }
    desk.pass(20_000);
    assert_eq!(desk.librarians[&active].copy_order(), order);
    let active = desk.active().expect("active");
    assert!(desk.holds_request(active, "a"));
    desk.request(active, "c");
    desk.pass(2_000);
    assert!(desk.holds_request(active, "c"));
}
