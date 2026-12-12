use super::*;
use crate::dice::Dice;
use crate::disk::PretendDisk;
use crate::pretend::{MEMBER, complete_from, librarian_id as id};
use crate::{CrawlRequest, FixedList, Input, ListName, Mark, Talk, first_list, quorum};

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
        .update(0, held(std::slice::from_ref(&original)), false, empty)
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
        .update(3, held(std::slice::from_ref(&other)), false, empty)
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

#[test]
fn comparisons_are_spaced_per_peer_even_when_refusals_keep_arriving() {
    let mut calls = Calls::default();
    let mut refused = |now, peer| {
        calls.result(
            now,
            id(peer),
            ResultOfCall::Answer(Answer::ListNotHeld(None)),
        )
    };
    assert_eq!(refused(0, 1), Some(Next::CompareNotes));
    assert_eq!(refused(1_000, 1), None);
    assert_eq!(refused(1_000, 2), Some(Next::CompareNotes));
    assert_eq!(refused(2_500, 1), None);
    assert_eq!(refused(3_500, 1), Some(Next::CompareNotes));
}

#[test]
fn the_limit_includes_the_shelf_and_fingerprint() {
    let mut shelf = peer(0);
    let list = fixed(1, &[1]);
    shelf
        .update(0, held(std::slice::from_ref(&list)), false, empty)
        .unwrap();
    let body = ask(1, 0, &list);
    let (_, sent) = shelf.take(1, id(1), &body, empty).unwrap();
    shelf.limit = sent[0].body.len() - 1;
    let (_, sent) = shelf.take(2, id(1), &body, empty).unwrap();
    assert!(sent.is_empty());
    assert_eq!(shelf.too_large, 1);
}

struct Mail {
    due: Time,
    from: usize,
    request: Request,
}

struct World {
    dice: Dice,
    shelves: [PeerShelf<PretendDisk>; 4],
    calls: [Calls; 4],
    mail: Vec<Mail>,
    now: Time,
    cut: usize,
    elected: BTreeMap<(ListName, u64), usize>,
    stopped: [Option<ListName>; 4],
    receipt: bool,
    sent: usize,
    compared: usize,
    dropped: u64,
}

impl World {
    fn new(seed: u64) -> Self {
        let mut dice = Dice::new(seed);
        let settings = Settings {
            heartbeat_ticks: 2,
            election_ticks: 12,
            ..Settings::default()
        };
        Self {
            shelves: std::array::from_fn(|i| {
                PeerShelf::new(id(i), dice.roll(), settings.clone(), 1 << 20)
            }),
            calls: std::array::from_fn(|_| Calls::default()),
            mail: Vec::new(),
            now: 0,
            cut: dice.below(3) as usize,
            dice,
            elected: BTreeMap::new(),
            stopped: [None; 4],
            receipt: false,
            sent: 0,
            compared: 0,
            dropped: 0,
        }
    }

    fn post(&mut self, from: usize, requests: Vec<Request>) {
        self.check(from);
        for request in requests {
            if !self.calls[from].send(self.now, request.to) {
                continue;
            }
            self.sent += 1;
            let to = request.to[1] as usize;
            let cut = (12_000..15_000).contains(&self.now) && [from, to].contains(&self.cut);
            if cut || self.fault(100) {
                let result = if cut {
                    ResultOfCall::NotConnected
                } else {
                    ResultOfCall::NoAnswer
                };
                if self.calls[from].result(self.now, request.to, result) == Some(Next::Reach) {
                    self.calls[from].reached(self.now, request.to, false);
                }
                continue;
            }
            if self.fault(100) {
                self.mail.push(Mail {
                    due: self.now + self.dice.between(50, 900),
                    from,
                    request: Request {
                        to: request.to,
                        body: request.body.clone(),
                    },
                });
            }
            let delay = if self.fault(250) {
                self.dice.between(100, 600)
            } else {
                50
            };
            self.mail.push(Mail {
                due: self.now + delay,
                from,
                request,
            });
        }
    }

    fn fault(&mut self, chance: u64) -> bool {
        (10_000..25_000).contains(&self.now) && self.dice.chance(chance)
    }

    fn learn(&mut self, i: usize, lists: Lists) {
        let requests = self.shelves[i]
            .update(self.now, lists, false, empty)
            .unwrap();
        self.post(i, requests);
    }

    fn restart(&mut self, i: usize) {
        let old = std::mem::replace(&mut self.shelves[i], peer(i));
        self.shelves[i].settings = old.settings.clone();
        self.shelves[i].seed = self.dice.roll();
        let lists = old.lists.clone();
        self.dropped += old.too_large;
        let mut disk = old.into_disk().unwrap();
        disk.crash(self.dice.chance(500));
        self.calls[i] = Calls::default();
        let requests = self.shelves[i]
            .update(self.now, lists, true, || Ok(disk))
            .unwrap();
        self.post(i, requests);
    }

    fn deliver(&mut self, mail: Mail) {
        let Mail { from, request, .. } = mail;
        let to = request.to[1] as usize;
        if self.fault(80) {
            assert_eq!(
                self.calls[from].result(self.now, request.to, ResultOfCall::Busy),
                None
            );
            return;
        }
        let (answer, requests) = self.shelves[to]
            .take(self.now, id(from), &request.body, empty)
            .unwrap();
        self.post(to, requests);
        let result = if self.fault(150) {
            ResultOfCall::NoAnswer
        } else {
            ResultOfCall::Answer(answer)
        };
        if self.calls[from].result(self.now, request.to, result) == Some(Next::CompareNotes) {
            self.compared += 1;
            for i in [from, to] {
                if !self.shelves[i]
                    .lists
                    .fixed
                    .iter()
                    .any(|list| list.name.shift == 2)
                {
                    let mut lists = self.shelves[i].lists.clone();
                    lists.fixed.push(fixed(2, &[1, 2, 3]));
                    self.learn(i, lists);
                }
            }
        }
    }

    fn check(&mut self, i: usize) {
        let Some(librarian) = self.shelves[i].librarian.as_mut() else {
            return;
        };
        let acted = librarian.take_acted();
        let floor = self.stopped[i];
        assert!(librarian.acts_from() >= floor);
        self.stopped[i] = librarian.acts_from();
        if librarian.is_active() {
            let list = librarian.name().unwrap();
            assert!(Some(list) >= self.stopped[i]);
            assert_eq!(
                *self.elected.entry((list, librarian.term())).or_insert(i),
                i
            );
        }
        for (list, _, answer) in acted {
            assert!(Some(list) >= floor);
            if matches!(answer, crate::Answer::Receipt { .. }) {
                self.receipt = true;
            }
        }
        let applied = librarian.take_applied();
        let mut active = std::collections::BTreeSet::new();
        for librarian in self
            .shelves
            .iter()
            .filter_map(PeerShelf::librarian)
            .filter(|l| l.is_active())
        {
            assert!(
                active.insert(librarian.name()),
                "two active under one list at {}",
                self.now
            );
        }
        for entry in applied.into_iter().filter(|entry| entry.took) {
            let mine = self.shelves[i].librarian().unwrap().disk().load();
            let list = mine.under.unwrap();
            let saved = mine
                .entries
                .iter()
                .find(|saved| saved.index == entry.index)
                .unwrap();
            let copies = self
                .shelves
                .iter()
                .filter_map(PeerShelf::librarian)
                .filter(|other| {
                    let disk = other.disk().load();
                    disk.under.as_ref() == Some(&list) && disk.entries.contains(saved)
                })
                .count();
            assert!(
                copies >= quorum(list.librarians.len()),
                "only {copies} copies at {}",
                self.now
            );
        }
    }

    fn run_to(&mut self, end: Time) {
        while self.now < end {
            self.now += 50;
            if self.now.is_multiple_of(100) {
                for i in 0..4 {
                    let requests = self.shelves[i].tick(self.now).unwrap();
                    self.post(i, requests);
                }
            }
            while let Some(i) = self.mail.iter().rposition(|mail| mail.due <= self.now) {
                let mail = self.mail.swap_remove(i);
                self.deliver(mail);
            }
        }
    }

    fn run(&mut self) {
        let first = fixed(0, &[0, 1, 2]);
        let next = fixed(1, &[0, 1, 2]);
        let last = fixed(2, &[1, 2, 3]);
        for i in 0..4 {
            self.learn(i, held(std::slice::from_ref(&first)));
        }
        self.run_to(5_000);
        let leader = self
            .shelves
            .iter()
            .position(|s| s.librarian().is_some_and(Librarian::is_active))
            .unwrap();
        let request = Input::Request(CrawlRequest {
            id: "saved".into(),
            pattern: "example.com/*".into(),
            from: None,
            limit: None,
            member: MEMBER.into(),
            requested_at: self.now,
        });
        let shelf = &mut self.shelves[leader];
        let librarian = shelf.librarian.as_mut().unwrap();
        let name = librarian.name();
        let outs = librarian.input(self.now, MEMBER, &minicbor::to_vec(request).unwrap());
        let requests = shelf.finish(name, outs).unwrap();
        self.post(leader, requests);
        self.run_to(10_000);
        assert!(self.receipt);
        for i in 0..3 {
            self.learn(i, held(&[first.clone(), next.clone()]));
            let delay = self.dice.between(1, 8) * 50;
            self.run_to(self.now + delay);
        }
        let mut replaced = next.clone();
        replaced.fingerprint = [82; 32];
        self.learn(self.cut, held(&[first.clone(), replaced]));
        self.run_to(12_000);
        self.restart(self.cut);
        let mut gap = held(&[first.clone(), last.clone()]);
        gap.complete_from = complete_from(
            [first.name, next.name, last.name].into_iter(),
            &gap.fixed.iter().map(|list| list.name).collect(),
        );
        self.learn(3, gap);
        self.run_to(16_000);
        self.learn(3, held(&[first.clone(), next.clone(), last]));
        self.run_to(20_000);
        self.restart(3);
        self.run_to(45_000);
        assert!(self.compared > 0, "the new list never crossed the cut");
        let new: Vec<_> = self.shelves[1..]
            .iter()
            .map(|s| s.librarian().unwrap())
            .collect();
        assert_eq!(new.iter().filter(|l| l.is_active()).count(), 1);
        let catalogue = new[0].catalogue().unwrap();
        assert!(catalogue.crawl_of_request("saved").is_some());
        for librarian in new {
            assert_eq!(librarian.name().unwrap().shift, 2);
            assert_eq!(librarian.catalogue(), Some(catalogue));
        }
    }
}

#[test]
fn work_faults_and_lists_arriving_in_different_orders_do_not_lose_a_change() {
    let mut sent = 0;
    let mut dropped = 0;
    for seed in 0..64 {
        let mut world = World::new(seed);
        world.run();
        sent += world.sent;
        dropped += world.dropped + world.shelves.iter().map(|s| s.too_large).sum::<u64>();
    }
    eprintln!("64 seeds: {sent} requests, {dropped} too large");
}
