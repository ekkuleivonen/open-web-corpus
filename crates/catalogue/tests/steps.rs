use std::collections::{BTreeMap, BTreeSet};

use owc_catalogue::disk::{Disk, PretendDisk};
use owc_catalogue::pretend::{complete_from, librarian_id};
use owc_catalogue::{
    Answer, CopyKey, CrawlRequest, FixedList, Input, Librarian, ListName, Lists, Mark, Out, PeerId,
    Settings, Shelf, Talk, Time, first_list,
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
    own_settings: BTreeMap<usize, Settings>,
}

fn mark(bytes: &[u8]) -> Mark {
    minicbor::decode::<Talk>(bytes).expect("a talk").mark
}

fn list_of(bytes: &[u8]) -> ListName {
    minicbor::decode::<Talk>(bytes).expect("a talk").list
}

impl Desk {
    fn new(first: &[usize]) -> Desk {
        Desk::with(first, |_| {})
    }

    fn with(first: &[usize], edit: impl FnOnce(&mut Settings)) -> Desk {
        let mut settings = Settings {
            election_ticks: 20,
            heartbeat_ticks: 4,
            piece: 256,
            ..Settings::default()
        };
        edit(&mut settings);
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
            own_settings: BTreeMap::new(),
        };
        for index in first {
            desk.start(*index, &[ListName::default()]);
        }
        desk
    }

    fn list(&mut self, librarians: &[usize], left_out: &[usize]) -> FixedList {
        let list = FixedList {
            fingerprint: [0; 32],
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
        let settings = self
            .own_settings
            .get(&index)
            .unwrap_or(&self.settings)
            .clone();
        let held: BTreeSet<ListName> = names.iter().copied().collect();
        let complete = complete_from(self.lists.iter().map(|list| list.name), &held);
        let librarian = Librarian::start(
            librarian_id(index),
            Shelf::whole_row(),
            settings,
            disk,
            index as u64 + 1,
            self.now,
            Lists {
                fixed: lists,
                complete_from: complete,
                kept_from: ListName::default(),
            },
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
            let mut held: BTreeSet<ListName> = librarian.lists().map(|known| known.name).collect();
            held.insert(list.name);
            let complete = complete_from(self.lists.iter().map(|known| known.name), &held);
            let outs = librarian.learn(now, list.clone(), complete);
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

    fn tick(&mut self) {
        self.now += 100;
        let now = self.now;
        let indexes: Vec<usize> = self.librarians.keys().copied().collect();
        for index in indexes {
            let outs = self.librarians.get_mut(&index).expect("running").tick(now);
            self.post(index, outs);
        }
    }

    fn pass(&mut self, length: Time) {
        for _ in 0..length / 100 {
            self.tick();
            self.deliver();
        }
    }

    fn pass_holding(&mut self, length: Time, hold: impl Fn(&Mail) -> bool) -> Vec<Mail> {
        let mut held = Vec::new();
        for _ in 0..length / 100 {
            self.tick();
            held.extend(self.deliver_where(&hold));
        }
        held
    }

    fn say(&mut self, from: usize, to: usize, list: ListName, mark: Mark) {
        let bytes = talk(from, to, list, mark);
        self.hand(Mail { from, to, bytes });
    }

    fn sent(&self, from: usize, to: usize, wanted: impl Fn(&Mark) -> bool) -> bool {
        self.mail
            .iter()
            .any(|mail| mail.from == from && mail.to == to && wanted(&mark(&mail.bytes)))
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

fn opens_without_first(bytes: &[u8]) -> bool {
    use prost::Message as _;
    let talk: Talk = minicbor::decode(bytes).expect("a talk");
    talk.mark == Mark::No
        && raft::eraftpb::Message::decode(talk.message.as_slice()).is_ok_and(|message| {
            message.index == 0
                && !message.entries.is_empty()
                && !message
                    .entries
                    .iter()
                    .any(|entry| owc_catalogue::running::is_first_change(&entry.data))
        })
}

fn raft_talk(from: usize, to: usize, list: ListName, message: &raft::eraftpb::Message) -> Vec<u8> {
    use prost::Message as _;
    minicbor::to_vec(Talk {
        from: librarian_id(from).into(),
        to: librarian_id(to).into(),
        mark: Mark::No,
        message: message.encode_to_vec().into(),
        list,
        copy: None,
        first: false,
    })
    .expect("encodes")
}

fn elected(desk: &mut Desk, name: ListName) -> usize {
    elected_within(desk, name, 60_000)
}

fn elected_within(desk: &mut Desk, name: ListName, length: Time) -> usize {
    for _ in 0..length / 100 {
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
    talk(3, to, list, Mark::AskCopy)
}

fn talk(from: usize, to: usize, list: ListName, mark: Mark) -> Vec<u8> {
    minicbor::to_vec(Talk {
        from: librarian_id(from).into(),
        to: librarian_id(to).into(),
        mark,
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

fn others(old: usize) -> Vec<usize> {
    [0, 1, 2]
        .into_iter()
        .filter(|index| *index != old)
        .collect()
}

fn offered(mail: &Mail) -> Option<CopyKey> {
    match mark(&mail.bytes) {
        Mark::HasCopy { copy } => copy,
        _ => None,
    }
}

#[test]
fn a_late_first_change_of_an_older_term_leaves_the_copy_held_alone() {
    let mut desk = Desk::new(&[0, 1, 2]);
    let old = elected(&mut desk, ListName::default());
    desk.request(old, "a");
    desk.pass(1_000);
    for index in others(old) {
        desk.kill(index);
    }
    let later = desk.list(&[3, 4, 5], &[0, 1, 2]);
    desk.cut_between(&[old], &[4, 5]);
    let slow = Settings {
        election_ticks: 400,
        ..desk.settings.clone()
    };
    desk.own_settings.insert(3, slow);
    for index in [3, 4, 5] {
        desk.start(index, &[ListName::default(), later.name]);
    }
    desk.learn(old, &later);
    desk.pass(5_000);
    assert!(desk.librarians[&3].copy_order().is_some());
    let mut late = Vec::new();
    let mut gone = None;
    for _ in 0..4_000 {
        desk.tick();
        let held = desk.deliver_where(|mail| mail.from != 3 && carries_first(&mail.bytes));
        if let Some(first) = held.first() {
            gone = Some(first.from);
            late.extend(held.into_iter().filter(|mail| mail.to == 3));
            break;
        }
    }
    let gone = gone.expect("4 or 5 was voted in");
    assert!(!late.is_empty(), "the first change was not sent to 3");
    desk.kill(gone);
    assert_eq!(elected_within(&mut desk, later.name, 200_000), 3);
    for mail in late {
        desk.hand(mail);
    }
    desk.deliver();
    desk.kill(3);
    desk.start(3, &[ListName::default(), later.name]);
    assert!(desk.holds_request(3, "a"));
}

#[test]
fn an_offer_whose_copy_is_gone_is_forgotten_and_its_holder_asked_again() {
    let mut desk = Desk::new(&[0, 1, 2]);
    let old = elected(&mut desk, ListName::default());
    desk.request(old, "a");
    desk.pass(1_000);
    let rest = others(old);
    let (lag, third) = (rest[0], rest[1]);
    desk.cut_between(&[lag], &[old, third]);
    desk.request(old, "b");
    desk.pass(2_000);
    let later = desk.list(&[lag, 3, 4], &[old, third]);
    desk.cut_between(&[old, third], &[3, 4]);
    for index in [3, 4] {
        desk.start(index, &[ListName::default(), later.name]);
    }
    desk.learn(lag, &later);
    let first = desk.librarians[&lag].copy_order();
    assert!(first.is_some());
    let from_lag = |mail: &Mail| mail.from == lag && offered(mail).is_some();
    let mut held = desk.pass_holding(1_000, from_lag);
    desk.cut.clear();
    desk.cut_between(&[old, third], &[3, 4]);
    desk.learn(old, &later);
    desk.learn(third, &later);
    held.extend(desk.pass_holding(5_000, from_lag));
    assert!(desk.librarians[&lag].copy_order() > first);
    desk.kill(old);
    desk.kill(third);
    let gone: Vec<Mail> = held
        .into_iter()
        .filter(|mail| offered(mail).map(|key| key.order) == first)
        .collect();
    assert!(!gone.is_empty(), "the lagging one offered nothing");
    for mail in gone {
        desk.hand(mail);
    }
    desk.deliver();
    let active = elected_within(&mut desk, later.name, 400_000);
    assert!(desk.holds_request(active, "a") && desk.holds_request(active, "b"));
}

#[test]
fn old_librarians_that_a_later_list_with_the_same_librarians_leaves_out_are_not_waited_for() {
    let mut desk = Desk::new(&[0, 1, 2]);
    let old = elected(&mut desk, ListName::default());
    desk.request(old, "a");
    desk.pass(1_000);
    let lost = others(old);
    for index in &lost {
        desk.kill(*index);
    }
    let later = desk.list(&[3, 4, 5], &[]);
    for index in [3, 4, 5] {
        desk.start(index, &[ListName::default(), later.name]);
    }
    desk.learn(old, &later);
    desk.pass(10_000);
    let again = desk.list(&[3, 4, 5], &lost);
    for index in [old, 3, 4, 5] {
        desk.learn(index, &again);
    }
    let active = elected_within(&mut desk, later.name, 400_000);
    assert!(desk.holds_request(active, "a"));
}

#[test]
fn an_ask_or_a_piece_request_naming_a_list_a_later_one_changed_is_refused() {
    let mut desk = Desk::new(&[0, 1, 2]);
    let old = elected(&mut desk, ListName::default());
    desk.request(old, "a");
    desk.pass(1_000);
    let one = desk.list(&[3], &[]);
    let two = desk.list(&[4, 5, 6], &[]);
    desk.start(3, &[ListName::default(), one.name]);
    desk.start(4, &[ListName::default(), one.name, two.name]);
    for index in [0, 1, 2] {
        desk.learn(index, &one);
        desk.learn(index, &two);
    }
    let offers = desk.pass_holding(5_000, |mail| mail.to == 4 && offered(mail).is_some());
    let key = offers
        .iter()
        .find(|mail| mail.from == old)
        .and_then(offered)
        .expect("the old one offered its copy for the later list");
    desk.kill(4);
    desk.say(
        3,
        old,
        one.name,
        Mark::WantPiece {
            copy: key,
            piece: 0,
        },
    );
    desk.say(
        9,
        old,
        two.name,
        Mark::WantPiece {
            copy: key,
            piece: 0,
        },
    );
    let piece = |mark: &Mark| matches!(mark, Mark::Piece { .. });
    assert!(!desk.sent(old, 3, piece) && !desk.sent(old, 9, piece));
    desk.deliver();
    desk.pass(330_000);
    assert!(desk.librarians[&3].catalogue().is_none());
    assert!(desk.refused(old, "older list") > 0);
}

#[test]
fn a_librarian_a_later_list_left_out_is_not_answered_by_the_catalogue_it_was_left_out_of() {
    let mut desk = Desk::new(&[0, 1, 2]);
    let old = elected(&mut desk, ListName::default());
    desk.request(old, "a");
    desk.pass(1_000);
    let one = desk.list(&[3, 4, 5], &[]);
    desk.cut_between(&[3], &[0, 1, 2, 4, 5]);
    for index in [3, 4, 5] {
        desk.start(index, &[ListName::default(), one.name]);
    }
    for index in [0, 1, 2] {
        desk.learn(index, &one);
    }
    elected(&mut desk, one.name);
    let two = desk.list(&[0, 4, 5], &[3]);
    for index in [0, 1, 2, 4, 5] {
        desk.learn(index, &two);
    }
    elected(&mut desk, two.name);
    desk.cut.clear();
    let answers = desk.pass_holding(10_000, |mail| {
        mail.to == 3 && matches!(mark(&mail.bytes), Mark::HasCopy { .. } | Mark::Piece { .. })
    });
    assert!(answers.is_empty(), "{} answers", answers.len());
    assert!(desk.refused(0, "older list") > 0);
}

#[test]
fn any_message_from_a_librarian_naming_a_later_list_stops_an_older_catalogue() {
    let none = CopyKey {
        order: Default::default(),
        length: 0,
        fingerprint: [0; 32].into(),
    };
    for mark in [
        Mark::HasCopy { copy: None },
        Mark::WantPiece {
            copy: none,
            piece: 0,
        },
        Mark::Piece {
            copy: none,
            piece: 0,
        },
        Mark::NoPiece { copy: none },
        Mark::Whole { copy: none },
    ] {
        let mut desk = Desk::new(&[0, 1, 2]);
        elected(&mut desk, ListName::default());
        let _between = desk.list(&[3, 4, 5], &[]);
        let again = desk.list(&[0, 1, 2], &[]);
        desk.learn(0, &again);
        assert_eq!(desk.librarians[&0].name(), Some(ListName::default()));
        desk.say(1, 0, again.name, mark);
        assert_eq!(
            desk.librarians[&0].acts_from(),
            Some(again.name),
            "{mark:?}"
        );
    }
}

#[test]
fn a_librarian_takes_no_copy_larger_than_it_holds() {
    let mut desk = Desk::new(&[0, 1, 2]);
    let old = elected(&mut desk, ListName::default());
    desk.request(old, "a");
    desk.pass(1_000);
    let later = desk.list(&[0, 1, 3], &[]);
    let small = Settings {
        most_copy: 64,
        ..desk.settings.clone()
    };
    desk.own_settings.insert(3, small);
    desk.start(3, &[ListName::default(), later.name]);
    for index in [0, 1, 2] {
        desk.learn(index, &later);
    }
    elected(&mut desk, later.name);
    desk.pass(10_000);
    assert_eq!(desk.librarians[&3].counts().copies_taken, 0);
    assert!(desk.librarians[&3].catalogue().is_none());
}

#[test]
fn a_librarian_behind_takes_no_whole_copy_larger_than_it_holds() {
    let mut desk = Desk::with(&[0, 1, 2], |settings| settings.compact_after = 2);
    let old = elected(&mut desk, ListName::default());
    let behind = others(old)[0];
    desk.kill(behind);
    for id in ["a", "b", "c", "d", "e"] {
        desk.request(old, id);
        desk.pass(500);
    }
    let small = Settings {
        most_copy: 64,
        ..desk.settings.clone()
    };
    desk.own_settings.insert(behind, small);
    desk.start(behind, &[ListName::default()]);
    desk.pass(10_000);
    assert!(desk.holds_request(old, "a"));
    assert!(!desk.holds_request(behind, "a"));
    assert!(desk.librarians[&behind].counts().whole_copies_too_large > 0);
}

#[test]
fn a_new_librarian_holding_a_copy_waits_for_no_list_older_than_it() {
    let mut desk = Desk::new(&[0, 1, 2]);
    let old = elected(&mut desk, ListName::default());
    desk.request(old, "a");
    desk.pass(1_000);
    let one = desk.list(&[3, 4, 5], &[]);
    for index in [3, 4, 5] {
        desk.start(index, &[ListName::default(), one.name]);
    }
    for index in [0, 1, 2] {
        desk.learn(index, &one);
    }
    elected(&mut desk, one.name);
    desk.pass(2_000);
    for index in [0, 1, 2] {
        desk.kill(index);
    }
    let two = desk.list(&[3, 4, 6], &[]);
    desk.start(6, &[ListName::default(), one.name, two.name]);
    for index in [3, 4, 5] {
        desk.learn(index, &two);
    }
    let active = elected(&mut desk, two.name);
    assert!(desk.holds_request(active, "a"));
}

#[test]
fn a_librarian_not_ready_votes_for_one_that_holds_the_first_change() {
    let mut desk = Desk::new(&[0, 1, 2]);
    let old = elected(&mut desk, ListName::default());
    desk.request(old, "a");
    desk.pass(1_000);
    let later = desk.list(&[3, 4, 5], &[]);
    desk.cut_between(&[5], &[0, 1, 2, 3, 4]);
    for index in [3, 4, 5] {
        desk.start(index, &[ListName::default(), later.name]);
    }
    for index in [0, 1, 2] {
        desk.learn(index, &later);
    }
    let first = elected(&mut desk, later.name);
    desk.pass(2_000);
    desk.kill(first);
    desk.cut.clear();
    desk.cut_between(&[5], &[0, 1, 2]);
    let other = if first == 3 { 4 } else { 3 };
    assert_eq!(elected(&mut desk, later.name), other);
    assert!(desk.holds_request(other, "a"));
}

fn tampered(bytes: &[u8]) -> Vec<u8> {
    let mut talk: Talk = minicbor::decode(bytes).expect("a talk");
    let mut message = talk.message.to_vec();
    for at in 0..message.len().saturating_sub(10) {
        if &message[at..at + 11] == b"example.com" {
            message[at + 2] = b'b';
        }
    }
    talk.message = message.into();
    minicbor::to_vec(&talk).expect("encodes")
}

#[test]
fn a_copy_that_does_not_match_its_fingerprint_is_never_taken() {
    let mut desk = Desk::with(&[0, 1, 2], |settings| settings.piece = 1 << 20);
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
    let mut tampered_pieces = 0;
    for _ in 0..300 {
        desk.tick();
        for _ in 0..50 {
            let pieces = desk.deliver_where(|mail| matches!(mark(&mail.bytes), Mark::Piece { .. }));
            if pieces.is_empty() {
                break;
            }
            for mail in pieces {
                tampered_pieces += 1;
                let bytes = tampered(&mail.bytes);
                desk.hand(Mail { bytes, ..mail });
            }
        }
    }
    assert!(tampered_pieces > 0);
    for index in [3, 4, 5] {
        let catalogue = desk.librarians[&index].catalogue();
        assert!(catalogue.is_none_or(|catalogue| catalogue.site("exbmple.com").is_none()));
    }
    assert!(desk.refused(3, "copy that does not add up") > 0);
}

#[test]
fn a_librarian_voted_in_sends_raft_s_empty_change_only_with_its_first_change() {
    let mut desk = Desk::new(&[0, 1, 2]);
    let old = elected(&mut desk, ListName::default());
    desk.request(old, "a");
    desk.pass(1_000);
    desk.request(old, "b");
    desk.deliver_where(|mail| mail.from == old && carries_entries(&mail.bytes));
    desk.cut_between(&[old], &others(old));
    let later = desk.list(&[3, 4, 5], &[]);
    desk.cut_between(&[old], &[3, 4]);
    desk.cut_between(&[5], &[3, 4]);
    for index in [3, 4, 5] {
        desk.start(index, &[ListName::default(), later.name]);
    }
    for index in [0, 1, 2] {
        desk.learn(index, &later);
    }
    let mut voted = None;
    for _ in 0..3_000 {
        desk.tick();
        let firsts = desk.deliver_where(|mail| {
            assert!(!opens_without_first(&mail.bytes));
            carries_first(&mail.bytes)
        });
        if let Some(mail) = firsts.first() {
            voted = Some(mail.from);
            break;
        }
    }
    let voted = voted.expect("3 or 4 was voted in");
    desk.kill(voted);
    desk.kill(old);
    assert!(desk.librarians[&5].copy_order() > desk.librarians[&(7 - voted)].copy_order());
    desk.cut.clear();
    let active = elected_within(&mut desk, later.name, 400_000);
    assert!(desk.holds_request(active, "a") && desk.holds_request(active, "b"));
}

#[test]
fn an_append_that_opens_a_log_with_no_first_change_is_refused() {
    let mut desk = Desk::new(&[0, 1, 2]);
    let old = elected(&mut desk, ListName::default());
    desk.request(old, "a");
    desk.pass(1_000);
    let later = desk.list(&[3, 4, 5], &[]);
    desk.start(3, &[ListName::default(), later.name]);
    let mut append = raft::eraftpb::Message::default();
    append.set_msg_type(raft::eraftpb::MessageType::MsgAppend);
    append.from = 2;
    append.to = 1;
    append.term = 1;
    append.entries = vec![raft::eraftpb::Entry {
        index: 1,
        term: 1,
        ..Default::default()
    }];
    let bytes = raft_talk(4, 3, later.name, &append);
    desk.hand(Mail {
        from: 4,
        to: 3,
        bytes,
    });
    assert_eq!(desk.librarians[&3].last_index(), 0);
    assert_eq!(desk.refused(3, "an opening Raft does not make"), 1);
}

fn saved_copy_matches_its_first_change(desk: &Desk, name: ListName) {
    for (index, librarian) in &desk.librarians {
        if librarian.name() != Some(name) {
            continue;
        }
        let saved = librarian.disk().load();
        let named = saved
            .entries
            .iter()
            .find_map(|entry| owc_catalogue::running::first_copy(&entry.data));
        if let Some(Some(key)) = named
            && saved
                .snapshot
                .metadata
                .as_ref()
                .is_none_or(|meta| meta.index == 0)
        {
            assert_eq!(
                saved.copy.as_ref().map(|copy| copy.key),
                Some(key),
                "librarian {index}"
            );
        }
    }
}

#[test]
fn late_pieces_of_a_first_changes_copy_from_an_older_term_leave_the_copy_held_alone() {
    let mut desk = Desk::with(&[0, 1, 2], |settings| settings.piece = 1 << 20);
    let old = elected(&mut desk, ListName::default());
    desk.request(old, "a");
    desk.pass(1_000);
    desk.request(old, "b");
    desk.deliver_where(|mail| mail.from == old && carries_entries(&mail.bytes));
    desk.cut_between(&[old], &others(old));
    let later = desk.list(&[3, 4, 5], &[]);
    desk.cut_between(&[old], &[3, 5]);
    desk.cut_between(&[5], &[3, 4]);
    let patient = Settings {
        copy_ask_again: 120_000,
        election_ticks: 400,
        ..desk.settings.clone()
    };
    desk.own_settings.insert(3, patient);
    for index in [3, 4, 5] {
        desk.start(index, &[ListName::default(), later.name]);
    }
    for index in [0, 1, 2] {
        desk.learn(index, &later);
    }
    let mut late = Vec::new();
    let stale = std::cell::RefCell::new(Vec::new());
    for _ in 0..3_000 {
        desk.tick();
        late.extend(desk.deliver_where(|mail| {
            if mail.from == 4 && mail.to == 3 && carries_first(&mail.bytes) {
                stale.borrow_mut().push(mail.bytes.clone());
            }
            mail.from == 4 && mail.to == 3 && matches!(mark(&mail.bytes), Mark::Piece { .. })
        }));
        if !late.is_empty() {
            break;
        }
    }
    assert!(
        !late.is_empty(),
        "3 never pulled the copy 4's first change names"
    );
    assert_eq!(desk.librarians[&3].pulling_from(), Some(librarian_id(4)));
    desk.cut.clear();
    desk.cut_between(&[4], &[0, 1, 2, 3, 5]);
    desk.cut_between(&[old], &[3, 5]);
    let mut taken = false;
    for _ in 0..3_000 {
        desk.tick();
        let firsts = desk.deliver_where(|mail| mail.from == 5 && carries_first(&mail.bytes));
        if let Some(first) = firsts.into_iter().find(|mail| mail.to == 3) {
            desk.hand(first);
            taken = desk.librarians[&3].holds_first();
            break;
        }
    }
    assert!(taken, "3 did not take 5's first change");
    let held = desk.librarians[&3].copy_order();
    for mail in late {
        desk.hand(mail);
    }
    saved_copy_matches_its_first_change(&desk, later.name);
    assert_eq!(desk.librarians[&3].copy_order(), held);
    assert_eq!(desk.librarians[&3].pulling_from(), None);
    let stale = stale.into_inner();
    assert!(!stale.is_empty());
    for bytes in stale {
        desk.hand(Mail {
            from: 4,
            to: 3,
            bytes,
        });
    }
    assert_eq!(desk.librarians[&3].pulling_from(), None);
    for _ in 0..50 {
        desk.pass(100);
        saved_copy_matches_its_first_change(&desk, later.name);
    }
    let active = elected(&mut desk, later.name);
    assert!(desk.librarians[&3].stopped().is_none());
    assert_eq!(
        desk.librarians[&3].catalogue().cloned(),
        desk.librarians[&active].catalogue().cloned()
    );
}

fn raft_message(bytes: &[u8]) -> Option<raft::eraftpb::Message> {
    use prost::Message as _;
    let talk: Talk = minicbor::decode(bytes).expect("a talk");
    (talk.mark == Mark::No)
        .then(|| raft::eraftpb::Message::decode(talk.message.as_slice()).ok())
        .flatten()
}

#[test]
fn a_librarian_holding_a_first_change_not_yet_committed_takes_a_later_terms_copy() {
    let mut desk = Desk::new(&[0, 1, 2]);
    let old = elected(&mut desk, ListName::default());
    desk.request(old, "a");
    desk.pass(1_000);
    desk.request(old, "b");
    desk.deliver_where(|mail| mail.from == old && carries_entries(&mail.bytes));
    desk.cut_between(&[old], &others(old));
    let later = desk.list(&[3, 4, 5], &[]);
    desk.cut_between(&[old], &[3, 4]);
    desk.cut_between(&[5], &others(old));
    desk.cut_between(&[5], &[3, 4]);
    let slow = Settings {
        election_ticks: 400,
        ..desk.settings.clone()
    };
    desk.own_settings.insert(3, slow);
    for index in [3, 4, 5] {
        desk.start(index, &[ListName::default(), later.name]);
    }
    for index in [0, 1, 2] {
        desk.learn(index, &later);
    }
    let acks = |mail: &Mail| {
        mail.from == 3
            && mail.to == 4
            && raft_message(&mail.bytes).is_some_and(|message| {
                message.msg_type() == raft::eraftpb::MessageType::MsgAppendResponse
                    && message.index >= 2
            })
    };
    for _ in 0..3_000 {
        desk.tick();
        desk.deliver_where(acks);
        if desk.librarians[&3].holds_first() {
            break;
        }
    }
    assert!(desk.librarians[&3].holds_first());
    assert!(desk.librarians[&3].catalogue().is_none());
    let first_held = desk.librarians[&3].copy_order();
    desk.kill(4);
    desk.disks.insert(4, PretendDisk::new());
    desk.cut.clear();
    desk.cut_between(&[old], &[3, 4]);
    desk.start(4, &[ListName::default(), later.name]);
    let mut gone = false;
    for _ in 0..3_000 {
        desk.tick();
        let firsts = desk.deliver_where(|mail| mail.to == 4 && carries_first(&mail.bytes));
        if firsts.iter().any(|mail| mail.from == 5) {
            gone = true;
            break;
        }
    }
    assert!(gone, "5 was never voted in");
    assert_ne!(first_held, desk.librarians[&5].copy_order());
    desk.kill(4);
    let active = elected(&mut desk, later.name);
    assert_eq!(active, 5);
    assert!(desk.holds_request(3, "a"));
}

#[test]
fn a_librarian_gives_up_the_pull_of_a_first_changes_copy_whose_only_holder_died() {
    let mut desk = Desk::new(&[0, 1, 2]);
    let old = elected(&mut desk, ListName::default());
    desk.request(old, "a");
    desk.pass(1_000);
    desk.request(old, "b");
    desk.deliver_where(|mail| mail.from == old && carries_entries(&mail.bytes));
    desk.cut_between(&[old], &others(old));
    let later = desk.list(&[3, 4, 5], &[]);
    desk.cut_between(&[3], &[0, 1, 2]);
    desk.cut_between(&[old], &[5]);
    let slow = Settings {
        election_ticks: 400,
        ..desk.settings.clone()
    };
    desk.own_settings.insert(5, slow);
    for index in [3, 4, 5] {
        desk.start(index, &[ListName::default(), later.name]);
    }
    for index in [0, 1, 2] {
        desk.learn(index, &later);
    }
    let mut pulling = false;
    for _ in 0..3_000 {
        desk.tick();
        desk.deliver_where(|mail| {
            mail.from == 4
                && ((mail.to == 5 && carries_first(&mail.bytes))
                    || matches!(mark(&mail.bytes), Mark::Piece { .. }))
        });
        if desk.librarians[&3].pulling_from() == Some(librarian_id(4)) {
            pulling = true;
            break;
        }
    }
    assert!(pulling, "3 never pulled the copy 4's first change names");
    assert_eq!(desk.librarians[&3].copy_order(), None);
    desk.kill(4);
    desk.kill(old);
    desk.cut.clear();
    let active = elected_within(&mut desk, later.name, 200_000);
    assert!(desk.holds_request(active, "a"));
}

#[test]
fn a_librarian_running_under_a_later_list_answers_no_ask_naming_an_earlier_one() {
    let mut desk = Desk::new(&[0, 1, 2]);
    elected(&mut desk, ListName::default());
    let _between = desk.list(&[3, 4, 5], &[]);
    let again = desk.list(&[0, 1, 2], &[]);
    desk.learn(0, &again);
    desk.say(1, 0, again.name, Mark::AskCopy);
    assert_eq!(desk.librarians[&0].name(), Some(again.name));
    desk.mail.clear();
    desk.say(1, 0, ListName::default(), Mark::AskCopy);
    assert!(!desk.sent(0, 1, |mark| matches!(mark, Mark::HasCopy { .. })));
    assert_eq!(desk.refused(0, "older list"), 1);
}

#[test]
fn a_librarian_forgets_only_lists_older_than_both_the_one_named_and_its_catalogues() {
    let mut desk = Desk::new(&[0, 1, 2]);
    elected(&mut desk, ListName::default());
    let one = desk.list(&[0, 1, 2], &[]);
    let two = desk.list(&[0, 1, 2], &[]);
    let names = |desk: &Desk, index: usize| -> Vec<ListName> {
        desk.librarians[&index]
            .lists()
            .map(|list| list.name)
            .collect()
    };
    desk.learn(0, &one);
    desk.learn(0, &two);
    let librarian = desk.librarians.get_mut(&0).expect("running");
    librarian.forget_lists_before(two.name);
    assert_eq!(names(&desk, 0), [ListName::default(), one.name, two.name]);
    desk.kill(0);
    desk.start(0, &[ListName::default(), one.name]);
    desk.say(1, 0, one.name, Mark::AskCopy);
    assert_eq!(desk.librarians[&0].name(), Some(one.name));
    desk.learn(0, &two);
    let librarian = desk.librarians.get_mut(&0).expect("running");
    librarian.forget_lists_before(two.name);
    assert_eq!(names(&desk, 0), [one.name, two.name]);
    desk.start(5, &[ListName::default(), one.name]);
    let beyond = ListName {
        restarts: 1,
        shift: 0,
    };
    let idle = desk.librarians.get_mut(&5).expect("running");
    idle.forget_lists_before(beyond);
    assert_eq!(names(&desk, 5), [one.name]);
}

#[test]
fn a_new_librarian_holding_only_the_last_list_waits_for_every_kept_list_before_it_is_ready() {
    let mut desk = Desk::new(&[0, 1, 2]);
    let old = elected(&mut desk, ListName::default());
    desk.request(old, "a");
    desk.pass(1_000);
    let one = desk.list(&[3, 4, 5], &[]);
    for index in [3, 4, 5] {
        desk.start(index, &[ListName::default(), one.name]);
    }
    for index in [0, 1, 2] {
        desk.learn(index, &one);
    }
    let active = elected(&mut desk, one.name);
    desk.request(active, "b");
    desk.pass(1_000);
    assert!(desk.holds_request(active, "b"));
    let two = desk.list(&[6, 7, 8], &[]);
    for index in [6, 7, 8] {
        desk.start(index, &[two.name]);
    }
    for index in [0, 1, 2, 3, 4, 5] {
        desk.learn(index, &two);
    }
    let first = desk.lists[0].clone();
    for missing in [&first, &one] {
        desk.pass(20_000);
        assert!(
            [6, 7, 8]
                .iter()
                .all(|index| !desk.librarians[index].is_ready(desk.now))
        );
        for index in [6, 7, 8] {
            desk.learn(index, missing);
        }
    }
    let active = elected(&mut desk, two.name);
    assert!(desk.holds_request(active, "a") && desk.holds_request(active, "b"));
}

#[test]
fn a_librarian_whose_first_changes_copy_comes_too_late_pulls_the_newest_again() {
    use raft::eraftpb::MessageType;
    let mut desk = Desk::with(&[0, 1, 2], |settings| settings.piece = 1 << 20);
    let old = elected(&mut desk, ListName::default());
    desk.request(old, "a");
    desk.pass(1_000);
    desk.request(old, "b");
    desk.deliver_where(|mail| mail.from == old && carries_entries(&mail.bytes));
    desk.cut_between(&[old], &others(old));
    let later = desk.list(&[3, 4, 5], &[]);
    desk.cut_between(&[old], &[3, 5]);
    let patient = Settings {
        copy_ask_again: 120_000,
        election_ticks: 400,
        ..desk.settings.clone()
    };
    desk.own_settings.insert(3, patient);
    desk.own_settings.insert(
        5,
        Settings {
            election_ticks: 400,
            ..desk.settings.clone()
        },
    );
    for index in [3, 4, 5] {
        desk.start(index, &[ListName::default(), later.name]);
    }
    for index in [0, 1, 2] {
        desk.learn(index, &later);
    }
    let heartbeat_to_3 = |mail: &Mail| {
        mail.from == 4
            && mail.to == 3
            && raft_message(&mail.bytes)
                .is_some_and(|message| message.msg_type() == MessageType::MsgHeartbeat)
    };
    let mut late = Vec::new();
    for _ in 0..3_000 {
        desk.tick();
        late.extend(desk.deliver_where(|mail| {
            (mail.to == 3 && matches!(mark(&mail.bytes), Mark::Piece { .. }))
                || (mail.from == 4 && mail.to == 5 && carries_first(&mail.bytes))
                || heartbeat_to_3(mail)
        }));
        if desk.librarians[&3].pulling_from() == Some(librarian_id(4)) {
            break;
        }
    }
    assert_eq!(desk.librarians[&3].pulling_from(), Some(librarian_id(4)));
    desk.cut_between(&[4], &[5]);
    for _ in 0..3_000 {
        desk.tick();
        late.extend(desk.deliver_where(|mail| {
            (mail.to == 3 && matches!(mark(&mail.bytes), Mark::Piece { .. }))
                || heartbeat_to_3(mail)
                || (mail.from == 3
                    && mail.to == 4
                    && raft_message(&mail.bytes).is_some_and(|message| {
                        message.msg_type() == MessageType::MsgRequestVoteResponse
                    }))
        }));
        if desk.librarians[&3].term() >= 2 {
            break;
        }
    }
    assert!(desk.librarians[&3].term() >= 2);
    desk.kill(4);
    desk.kill(old);
    desk.cut.clear();
    for mail in late.into_iter().filter(|mail| mail.from == 4) {
        desk.hand(mail);
    }
    assert!(desk.refused(3, "first change too late") > 0);
    let active = elected_within(&mut desk, later.name, 200_000);
    assert!(desk.holds_request(active, "a"));
}

enum Hand3 {
    Nothing,
    Uncommitted,
    All,
}

fn four_voted_in(hand: Hand3) -> (Desk, ListName, CopyKey) {
    let mut desk = Desk::with(&[0, 1, 2], |settings| settings.piece = 1 << 20);
    let old = elected(&mut desk, ListName::default());
    desk.request(old, "a");
    desk.pass(1_000);
    desk.request(old, "b");
    desk.deliver_where(|mail| mail.from == old && carries_entries(&mail.bytes));
    desk.cut_between(&[old], &others(old));
    let later = desk.list(&[3, 4, 5], &[]);
    desk.cut_between(&[old], &[3, 5]);
    let slow = Settings {
        election_ticks: 400,
        ..desk.settings.clone()
    };
    desk.own_settings.insert(3, slow.clone());
    desk.own_settings.insert(5, slow);
    for index in [3, 4, 5] {
        desk.start(index, &[ListName::default(), later.name]);
    }
    for index in [0, 1, 2] {
        desk.learn(index, &later);
    }
    let offers = std::cell::RefCell::new(None);
    for _ in 0..3_000 {
        desk.tick();
        desk.deliver_where(|mail| {
            if mail.to == 5
                && mail.from != old
                && let Some(key) = offered(mail)
            {
                *offers.borrow_mut() = Some(key);
            }
            let first = mail.from == 4 && carries_first(&mail.bytes);
            let ack = mail.from == 3
                && mail.to == 4
                && raft_message(&mail.bytes).is_some_and(|message| {
                    message.msg_type() == raft::eraftpb::MessageType::MsgAppendResponse
                        && message.index >= 2
                });
            match hand {
                Hand3::Nothing => first,
                Hand3::Uncommitted => (first && mail.to == 5) || ack,
                Hand3::All => first && mail.to == 5,
            }
        });
        let done = match hand {
            Hand3::Nothing => true,
            Hand3::Uncommitted => desk.librarians[&3].holds_first(),
            Hand3::All => desk.librarians[&3].catalogue().is_some(),
        };
        if desk.librarians[&4].is_active() && done {
            break;
        }
    }
    assert!(desk.librarians[&4].is_active());
    let key = offers.into_inner().expect("5 was offered the copy");
    assert_eq!(desk.librarians[&5].copy_order(), Some(key.order));
    assert_ne!(desk.librarians[&4].copy_order(), Some(key.order));
    (desk, later.name, key)
}

fn started(copy: Option<CopyKey>) -> Option<owc_catalogue::Change> {
    Some(owc_catalogue::Change::Started { copy })
}

fn rate_set() -> Option<owc_catalogue::Change> {
    Some(owc_catalogue::Change::RateSet {
        site: "site.test".to_owned(),
        pace: owc_catalogue::Pace(10),
    })
}

fn forged(
    from: usize,
    to: usize,
    list: ListName,
    (term, index, log_term, commit): (u64, u64, u64, u64),
    entries: &[(u64, Option<owc_catalogue::Change>)],
) -> Mail {
    let mut append = raft::eraftpb::Message::default();
    append.set_msg_type(raft::eraftpb::MessageType::MsgAppend);
    append.from = from as u64 - 2;
    append.to = to as u64 - 2;
    append.term = term;
    append.index = index;
    append.log_term = log_term;
    append.commit = commit;
    append.entries = entries
        .iter()
        .zip(index + 1..)
        .map(|((term, change), index)| raft::eraftpb::Entry {
            index,
            term: *term,
            data: change.clone().map_or_else(Vec::new, |change| {
                minicbor::to_vec(owc_catalogue::Entry { at: 0, change }).expect("encodes")
            }),
            ..Default::default()
        })
        .collect();
    Mail {
        from,
        to,
        bytes: raft_talk(from, to, list, &append),
    }
}

fn forged_first(
    from: usize,
    to: usize,
    list: ListName,
    (term, index, log_term, commit): (u64, u64, u64, u64),
    copy: Option<CopyKey>,
) -> Mail {
    let mut entries = Vec::new();
    if index == 0 {
        entries.push((term, None));
    }
    entries.push((term, started(copy)));
    forged(from, to, list, (term, index, log_term, commit), &entries)
}

fn copy_of(desk: &Desk, index: usize) -> CopyKey {
    desk.librarians[&index]
        .disk()
        .load()
        .copy
        .expect("a saved copy")
        .key
}

#[test]
fn the_active_librarian_takes_no_first_change_from_an_append_of_its_own_term() {
    let (mut desk, later, key) = four_voted_in(Hand3::Nothing);
    let term = desk.librarians[&4].term();
    desk.hand(forged_first(5, 4, later, (term, 0, 0, 0), Some(key)));
    assert_eq!(desk.librarians[&4].pulling_from(), None);
    saved_copy_matches_its_first_change(&desk, later);
}

#[test]
fn a_first_change_is_taken_only_where_it_opens_the_log() {
    let (mut desk, later, key) = four_voted_in(Hand3::Uncommitted);
    let term = desk.librarians[&4].term();
    let held = desk.librarians[&3].copy_order();
    for (index, copy) in [(1, None), (1, Some(key)), (2, Some(key))] {
        desk.hand(forged_first(
            5,
            3,
            later,
            (term + 1, index, term, index + 1),
            copy,
        ));
    }
    let three = &desk.librarians[&3];
    assert_eq!(three.pulling_from(), None);
    assert!(three.catalogue().is_none());
    assert!(three.stopped().is_none());
    assert_eq!(three.last_index(), 2);
    assert_eq!(three.copy_order(), held);
    assert_eq!(
        desk.refused(3, "a first change past the opening of the log"),
        3
    );
    saved_copy_matches_its_first_change(&desk, later);
    desk.mail.clear();
    desk.hand(forged_first(
        5,
        3,
        later,
        (term + 1, 1, term + 1, 0),
        Some(key),
    ));
    assert!(desk.mail.iter().any(|mail| mail.from == 3
        && mail.to == 5
        && raft_message(&mail.bytes).is_some_and(|message| {
            message.msg_type() == raft::eraftpb::MessageType::MsgAppendResponse && message.reject
        })));
}

#[test]
fn a_librarian_whose_catalogue_has_started_pulls_no_copy_for_another_first_change() {
    let (mut desk, later, key) = four_voted_in(Hand3::All);
    let term = desk.librarians[&4].term() + 1;
    desk.hand(forged_first(5, 3, later, (term, 0, 0, 0), Some(key)));
    assert_eq!(desk.librarians[&3].pulling_from(), None);
}

#[test]
fn a_whole_copy_named_by_two_active_librarians_is_taken_with_the_message_it_keeps() {
    use prost::Message as _;
    let mut desk = Desk::with(&[0, 1, 2], |settings| {
        settings.compact_after = 2;
        settings.piece = 1 << 20;
    });
    let old = elected(&mut desk, ListName::default());
    let behind = others(old)[0];
    let other = others(old)[1];
    desk.kill(behind);
    for id in ["a", "b", "c", "d", "e"] {
        desk.request(old, id);
        desk.pass(500);
    }
    desk.start(behind, &[ListName::default()]);
    let mut wholes = Vec::new();
    for _ in 0..100 {
        desk.tick();
        wholes.extend(desk.deliver_where(|mail| {
            mail.to == behind && matches!(mark(&mail.bytes), Mark::Whole { .. })
        }));
        if !wholes.is_empty() {
            break;
        }
    }
    let whole = wholes.remove(0);
    let mut talk: Talk = minicbor::decode(&whole.bytes).expect("a talk");
    let mut message = raft::eraftpb::Message::decode(talk.message.as_slice()).expect("a message");
    let applied = message
        .snapshot
        .as_ref()
        .and_then(|snapshot| snapshot.metadata.as_ref())
        .expect("a whole copy")
        .index;
    desk.hand(whole);
    let pieces = desk
        .deliver_where(|mail| mail.to == behind && matches!(mark(&mail.bytes), Mark::Piece { .. }));
    assert_eq!(pieces.len(), 1);
    message.from = other as u64 + 1;
    talk.from = librarian_id(other).into();
    talk.message = message.encode_to_vec().into();
    desk.hand(Mail {
        from: other,
        to: behind,
        bytes: minicbor::to_vec(&talk).expect("encodes"),
    });
    for mail in pieces {
        desk.hand(mail);
    }
    assert!(desk.librarians[&behind].applied() >= applied);
}

#[test]
fn a_new_librarian_whose_peer_keeps_only_the_last_list_is_not_held_up() {
    let mut desk = Desk::new(&[0, 1, 2]);
    elected(&mut desk, ListName::default());
    let one = desk.list(&[3, 4, 5], &[]);
    for index in [3, 4, 5] {
        desk.start(index, &[one.name]);
        desk.librarians
            .get_mut(&index)
            .expect("running")
            .forget_lists_before(one.name);
    }
    elected(&mut desk, one.name);
}

#[test]
fn an_opening_append_whose_first_change_the_log_already_holds_pulls_no_copy() {
    for later_term in [false, true] {
        let (mut desk, later, key) = four_voted_in(Hand3::Uncommitted);
        let term = desk.librarians[&4].term();
        let held = copy_of(&desk, 3);
        let mut entries = vec![(term, None), (term, started(Some(key)))];
        if later_term {
            entries.push((term + 1, rate_set()));
        }
        let sent = term + u64::from(later_term);
        desk.hand(forged(5, 3, later, (sent, 0, 0, 0), &entries));
        assert_eq!(desk.librarians[&3].pulling_from(), None);
        desk.pass(5_000);
        assert_eq!(copy_of(&desk, 3), held);
        saved_copy_matches_its_first_change(&desk, later);
    }
}

#[test]
fn an_opening_append_is_taken_only_in_the_shape_raft_opens_a_log() {
    let (mut desk, later, key) = four_voted_in(Hand3::Uncommitted);
    let term = desk.librarians[&4].term();
    let held = copy_of(&desk, 3);
    let openings = [
        (
            3,
            vec![
                (term, None),
                (term, started(Some(held))),
                (term + 1, started(Some(key))),
            ],
        ),
        (
            3,
            vec![(term, None), (term, rate_set()), (term + 1, started(None))],
        ),
        (0, vec![(term + 1, None), (term + 1, rate_set())]),
        (0, vec![(term, None), (term + 1, started(Some(key)))]),
        (
            0,
            vec![(term + 1, rate_set()), (term + 1, started(Some(held)))],
        ),
        (1, vec![(term, None), (term, started(Some(held)))]),
    ];
    for (commit, entries) in &openings {
        desk.hand(forged(5, 3, later, (term + 1, 0, 0, *commit), entries));
    }
    let three = &desk.librarians[&3];
    assert_eq!(three.applied(), 0);
    assert_eq!(three.last_index(), 2);
    assert!(three.holds_first());
    assert_eq!(three.pulling_from(), None);
    assert_eq!(desk.refused(3, "an opening Raft does not make"), 6);
}

#[test]
fn an_append_after_the_opening_never_replaces_the_first_change() {
    let (mut desk, later, _) = four_voted_in(Hand3::Uncommitted);
    let term = desk.librarians[&4].term();
    desk.hand(forged(
        5,
        3,
        later,
        (term + 1, 1, term, 2),
        &[(term + 1, rate_set())],
    ));
    let three = &desk.librarians[&3];
    assert_eq!(three.applied(), 0);
    assert!(three.holds_first());
    assert_eq!(desk.refused(3, "a first change replaced"), 1);
}

#[test]
fn the_start_list_survives_a_restart_and_a_conflicting_list_for_the_same_shift() {
    let mut desk = Desk::new(&[0]);
    let mut original = desk.lists[0].clone();
    original.fingerprint = [7; 32];
    original.reliable.insert(librarian_id(2));
    desk.learn(0, &original);
    desk.kill(0);
    let other = first_list(&[librarian_id(1)]);
    desk.lists[0] = other.clone();
    desk.start(0, &[original.name]);
    assert_eq!(
        desk.librarians[&0].lists().next().unwrap().fingerprint,
        original.fingerprint
    );
    desk.learn(0, &other);
    assert_eq!(desk.librarians[&0].lists().next(), Some(&original));
    let later = desk.list(&[1], &[]);
    desk.learn(0, &later);
    assert_eq!(desk.librarians[&0].last_list(), Some(later.name));
    assert_eq!(desk.librarians[&0].name(), None);
}
