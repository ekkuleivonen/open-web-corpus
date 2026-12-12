use owc_catalogue::disk::PretendDisk;
use owc_catalogue::pretend::librarian_id;
use owc_catalogue::{
    Answer, Ask, CrawlRequest, GiveBack, Input, LeaseGiven, LeaseId, Librarian, ListName, Lists,
    Mark, Out, Outcome, Pace, PeerId, Settings, Shelf, Talk, Time, Why, first_list,
};
use prost::Message as _;
use raft::eraftpb::{Message, MessageType};

const PEER: PeerId = [40; 32];
const MEMBER: PeerId = [41; 32];
const STRANGER: PeerId = [42; 32];

struct Mail {
    from: usize,
    to: usize,
    bytes: Vec<u8>,
}

struct Hand {
    librarians: Vec<Librarian<PretendDisk>>,
    now: Vec<Time>,
    mail: Vec<Mail>,
    answers: Vec<(usize, PeerId, Answer)>,
    cut: Option<usize>,
}

fn kind(bytes: &[u8]) -> (MessageType, Message) {
    let talk: Talk = minicbor::decode(bytes).expect("a talk");
    let message = Message::decode(talk.message.as_slice()).expect("a message");
    (
        MessageType::try_from(message.msg_type).expect("a kind"),
        message,
    )
}

impl Hand {
    fn new(settings: Settings) -> Hand {
        Hand::with(3, settings)
    }

    fn with(count: usize, settings: Settings) -> Hand {
        Hand::each(vec![settings; count])
    }

    fn each(settings: Vec<Settings>) -> Hand {
        let count = settings.len();
        let line: Vec<PeerId> = (0..count).map(librarian_id).collect();
        let librarians = (0..count)
            .map(|index| {
                Librarian::start(
                    line[index],
                    Shelf::whole_row(),
                    settings[index].clone(),
                    PretendDisk::new(),
                    index as u64 + 1,
                    0,
                    Lists {
                        fixed: vec![first_list(&line)],
                        complete_from: Some(ListName::default()),
                        kept_from: ListName::default(),
                    },
                )
                .expect("starts")
            })
            .collect();
        Hand {
            librarians,
            now: vec![0; count],
            mail: Vec::new(),
            answers: Vec::new(),
            cut: None,
        }
    }

    fn post(&mut self, from: usize, outs: Vec<Out>) {
        for out in outs {
            match out {
                Out::Talk { to, bytes } => {
                    let to = (0..self.librarians.len())
                        .find(|index| librarian_id(*index) == to)
                        .expect("one of the shelf's librarians");
                    self.mail.push(Mail { from, to, bytes });
                }
                Out::Answer { to, answer } => self.answers.push((from, to, answer)),
            }
        }
    }

    fn open(&self, mail: &Mail) -> bool {
        self.cut
            .is_none_or(|cut| mail.from != cut && mail.to != cut)
    }

    fn deliver_where(&mut self, keep: impl Fn(&Mail) -> bool) -> Vec<Mail> {
        let mut held = Vec::new();
        for _ in 0..100 {
            let mail = std::mem::take(&mut self.mail);
            if mail.is_empty() {
                break;
            }
            for one in mail {
                if !self.open(&one) {
                    continue;
                }
                if keep(&one) {
                    held.push(one);
                    continue;
                }
                let outs = self.librarians[one.to].talk(
                    self.now[one.to],
                    librarian_id(one.from),
                    &one.bytes,
                );
                self.post(one.to, outs);
            }
        }
        held
    }

    fn deliver(&mut self) {
        self.deliver_where(|_| false);
    }

    fn tick(&mut self, index: usize, by: Time) {
        self.now[index] += by;
        let outs = self.librarians[index].tick(self.now[index]);
        self.post(index, outs);
    }

    fn tick_all(&mut self, by: Time) {
        for index in 0..self.librarians.len() {
            self.tick(index, by);
        }
        self.deliver();
    }

    fn active(&self) -> Option<usize> {
        (0..self.librarians.len())
            .filter(|index| Some(*index) != self.cut)
            .find(|index| self.librarians[*index].is_active())
    }

    fn elect(&mut self) -> usize {
        for _ in 0..1_000 {
            self.tick_all(100);
            if let Some(active) = self.active() {
                return active;
            }
        }
        panic!("nobody became active");
    }

    fn input(&mut self, index: usize, from: PeerId, input: &Input) {
        let bytes = minicbor::to_vec(input).expect("encodes");
        let outs = self.librarians[index].input(self.now[index], from, &bytes);
        self.post(index, outs);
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
        self.input(index, MEMBER, &Input::Request(request));
    }

    fn ask(&mut self, index: usize, number: u64, none_from: Option<PeerId>) {
        self.ask_as(index, PEER, number, none_from);
    }

    fn ask_as(&mut self, index: usize, peer: PeerId, number: u64, none_from: Option<PeerId>) {
        let ask = Ask {
            peer: peer.into(),
            member: peer.into(),
            minimum: 0,
            most_pace: Pace::per_second(1),
            site: "example.com".to_owned(),
            number,
            none_from: none_from.map(Into::into),
        };
        self.input(index, peer, &Input::Ask(ask));
    }

    fn give_back(&mut self, index: usize, peer: PeerId, given: &LeaseGiven, links: &[&str]) {
        let outcomes = given
            .fetches
            .iter()
            .map(|_| Outcome::Fetched {
                flagged: false,
                capture: None,
                links: links.iter().map(|link| link.to_string()).collect(),
                jumps: Vec::new(),
            })
            .collect();
        let back = GiveBack {
            site: given.site.clone(),
            crawl: given.crawl.clone(),
            lease: given.lease,
            outcomes,
            none_from: None,
        };
        self.input(index, peer, &Input::GiveBack(back));
    }

    fn leases_from(&self, index: usize) -> usize {
        self.leases_to(index, None).len()
    }

    fn leases_to(&self, index: usize, peer: Option<PeerId>) -> Vec<LeaseGiven> {
        self.answers
            .iter()
            .filter(|(from, to, _)| *from == index && peer.is_none_or(|peer| peer == *to))
            .filter_map(|(_, _, answer)| match answer {
                Answer::Lease(given) => Some(given.clone()),
                _ => None,
            })
            .collect()
    }
}

#[test]
fn a_whole_copy_that_arrives_late_does_not_undo_what_was_committed() {
    let settings = Settings {
        compact_after: 4,
        ..Settings::default()
    };
    let mut hand = Hand::new(settings);
    let active = hand.elect();
    let starved = (active + 1) % 3;
    hand.cut = Some(starved);
    for number in 0..12 {
        hand.request(active, &format!("early-{number}"));
        hand.deliver();
    }
    hand.cut = None;
    let mut late = None;
    for _ in 0..200 {
        hand.tick_all(0);
        hand.tick(active, 100);
        let held = hand.deliver_where(|mail| {
            mail.to == starved && kind(&mail.bytes).0 == MessageType::MsgSnapshot
        });
        for mail in held {
            if late.is_none() {
                late = Some(mail);
            } else {
                let outs = hand.librarians[starved].talk(
                    hand.now[starved],
                    librarian_id(mail.from),
                    &mail.bytes,
                );
                hand.post(starved, outs);
                hand.deliver();
            }
        }
        if hand.librarians[starved].catalogue() == hand.librarians[active].catalogue() {
            break;
        }
    }
    let late = late.expect("a whole copy was sent");
    assert_eq!(
        hand.librarians[starved].catalogue(),
        hand.librarians[active].catalogue()
    );
    for number in 0..3 {
        hand.request(active, &format!("later-{number}"));
        hand.deliver();
    }
    hand.tick(active, 100);
    hand.deliver();
    let applied = hand.librarians[starved].applied();
    let held = hand.librarians[starved]
        .catalogue()
        .expect("running")
        .clone();
    assert!(held.crawl_of_request("later-2").is_some());
    let outs =
        hand.librarians[starved].talk(hand.now[starved], librarian_id(late.from), &late.bytes);
    hand.post(starved, outs);
    hand.deliver();
    assert!(hand.librarians[starved].applied() >= applied);
    assert_eq!(hand.librarians[starved].catalogue(), Some(&held));
}

#[test]
fn a_librarian_that_voted_for_a_new_active_one_never_lets_the_old_one_act() {
    let mut hand = Hand::new(Settings::default());
    let old = hand.elect();
    hand.request(old, "crawl");
    hand.deliver();
    hand.ask(old, 1, None);
    let held = hand.deliver_where(|mail| {
        let (kind, message) = kind(&mail.bytes);
        mail.from == old && kind == MessageType::MsgAppend && !message.entries.is_empty()
    });
    assert!(!held.is_empty());
    assert_eq!(
        hand.leases_from(old),
        0,
        "nothing acted on before a quorum has it"
    );
    hand.cut = Some(old);
    let new = hand.elect();
    assert_ne!(new, old);
    hand.cut = None;
    for mail in held {
        let outs = hand.librarians[mail.to].talk(hand.now[mail.to], librarian_id(old), &mail.bytes);
        hand.post(mail.to, outs);
    }
    hand.deliver();
    hand.tick_all(100);
    assert_eq!(hand.leases_from(old), 0, "the old one acted after the vote");
    assert!(!hand.librarians[old].is_active());
    assert!(hand.answers.iter().any(|(from, _, answer)| *from == old
        && matches!(answer, Answer::Refused { work, why: Why::NotActive { .. } } if work.lease.is_some())));
    hand.ask(new, 2, None);
    hand.deliver();
    assert_eq!(hand.leases_from(new), 1);
}

#[test]
fn a_message_from_anyone_but_the_three_changes_nothing() {
    let mut hand = Hand::new(Settings::default());
    let active = hand.elect();
    let (standby, third) = ((active + 1) % 3, (active + 2) % 3);
    hand.request(active, "crawl");
    let held = hand
        .deliver_where(|mail| mail.to == standby && kind(&mail.bytes).0 == MessageType::MsgAppend);
    let append = held
        .into_iter()
        .find(|mail| !kind(&mail.bytes).1.entries.is_empty())
        .expect("an append");
    let before = hand.librarians[standby].last_index();
    let outs = hand.librarians[standby].talk(hand.now[standby], STRANGER, &append.bytes);
    assert!(outs.is_empty());
    let mut forged: Talk = minicbor::decode(&append.bytes).expect("a talk");
    forged.from = librarian_id(third).into();
    let forged = minicbor::to_vec(&forged).expect("encodes");
    let outs = hand.librarians[standby].talk(hand.now[standby], librarian_id(active), &forged);
    assert!(outs.is_empty());
    let outs = hand.librarians[standby].talk(hand.now[standby], librarian_id(third), &append.bytes);
    assert!(outs.is_empty());
    assert_eq!(hand.librarians[standby].last_index(), before);
    assert_eq!(
        hand.librarians[standby].counts().refused.get("stranger"),
        Some(&3)
    );
    let outs =
        hand.librarians[standby].talk(hand.now[standby], librarian_id(active), &append.bytes);
    hand.post(standby, outs);
    assert!(hand.librarians[standby].last_index() > before);
}

fn pass(hand: &mut Hand, length: Time) {
    for _ in 0..length / 100 {
        hand.tick_all(100);
    }
}

fn mark(bytes: &[u8]) -> Mark {
    minicbor::decode::<Talk>(bytes).expect("a talk").mark
}

#[test]
fn a_standby_asks_about_a_stuck_active_one_only_with_a_peers_word() {
    let stuck_wait = 20_000;
    let mut hand = Hand::new(Settings {
        stuck_wait,
        ..Settings::default()
    });
    let stuck = hand.elect();
    let caller = (stuck + 1) % 3;
    hand.request(stuck, "crawl");
    hand.deliver();
    pass(&mut hand, stuck_wait + 5_000);
    assert_eq!(hand.librarians[caller].counts().stuck_questions, 0);
    assert!(hand.librarians[stuck].is_active());
    hand.ask(caller, 1, Some(librarian_id(stuck)));
    pass(&mut hand, 1_000);
    assert_eq!(hand.librarians[caller].counts().stuck_calls, 1);
    assert!(hand.librarians[caller].is_active());
}

#[test]
fn a_stuck_active_one_is_replaced_by_two_librarians_or_by_three_with_one_away() {
    let stuck_wait = 20_000;
    let ask_again = 5_000;
    for (count, away) in [(2, false), (3, true)] {
        let mut hand = Hand::with(
            count,
            Settings {
                stuck_wait,
                stuck_ask_again: ask_again,
                ..Settings::default()
            },
        );
        let stuck = hand.elect();
        let caller = (stuck + 1) % count;
        if away {
            hand.cut = Some((stuck + 2) % count);
        }
        hand.request(stuck, "crawl");
        hand.deliver();
        pass(&mut hand, stuck_wait + 1_000);
        hand.ask(caller, 1, Some(librarian_id(stuck)));
        hand.tick(caller, 100);
        let lost = hand.deliver_where(|mail| mail.from == caller);
        assert!(
            lost.iter()
                .any(|mail| matches!(mark(&mail.bytes), Mark::AskStuck { .. }))
        );
        pass(&mut hand, ask_again + 1_000);
        let what = format!("{count} librarians");
        assert_eq!(
            hand.librarians[caller].counts().stuck_questions,
            2,
            "{what}"
        );
        assert_eq!(hand.librarians[caller].counts().stuck_calls, 1, "{what}");
        assert!(hand.librarians[caller].is_active(), "{what}");
        assert!(!hand.librarians[stuck].is_active(), "{what}");
    }
}

#[test]
fn pages_that_wait_are_judged_from_when_they_started_to_wait() {
    let stuck_wait = 20_000;
    let mut hand = Hand::new(Settings {
        stuck_wait,
        ..Settings::default()
    });
    let active = hand.elect();
    let caller = (active + 1) % 3;
    pass(&mut hand, stuck_wait + 10_000);
    hand.request(active, "new");
    hand.deliver();
    pass(&mut hand, 1_000);
    hand.ask(caller, 1, Some(librarian_id(active)));
    pass(&mut hand, 1_000);
    assert_eq!(hand.librarians[caller].counts().stuck_questions, 0);
    assert!(hand.librarians[active].is_active());
}

#[test]
fn an_agreement_that_arrives_after_a_lease_went_out_calls_no_vote() {
    let stuck_wait = 20_000;
    let mut hand = Hand::new(Settings {
        stuck_wait,
        ..Settings::default()
    });
    let active = hand.elect();
    let caller = (active + 1) % 3;
    hand.request(active, "crawl");
    hand.deliver();
    pass(&mut hand, stuck_wait + 5_000);
    hand.ask(caller, 1, Some(librarian_id(active)));
    hand.tick(caller, 100);
    let agreements =
        hand.deliver_where(|mail| matches!(mark(&mail.bytes), Mark::AgreeStuck { .. }));
    assert_eq!(agreements.len(), 2, "both others agree, the active one too");
    hand.ask(active, 2, None);
    hand.deliver();
    assert_eq!(hand.leases_from(active), 1);
    hand.tick_all(1_000);
    let term = hand.librarians[active].term();
    for mail in agreements {
        let outs =
            hand.librarians[caller].talk(hand.now[caller], librarian_id(mail.from), &mail.bytes);
        hand.post(caller, outs);
    }
    hand.deliver();
    pass(&mut hand, 2_000);
    assert_eq!(hand.librarians[caller].counts().stuck_calls, 0);
    assert!(hand.librarians[active].is_active());
    assert_eq!(hand.librarians[active].term(), term);
}

#[test]
fn a_vote_that_ignores_a_working_active_one_is_refused_unless_marked_and_agreed() {
    let mut hand = Hand::new(Settings::default());
    let active = hand.elect();
    let (standby, third) = ((active + 1) % 3, (active + 2) % 3);
    hand.request(active, "crawl");
    hand.deliver();
    pass(&mut hand, 2_000);
    let term = hand.librarians[active].term();
    let last_lease = hand.librarians[standby]
        .catalogue()
        .expect("running")
        .last_lease;
    for mark in [Mark::No, Mark::CallStuck { last_lease }] {
        for to in [active, third] {
            let mut vote = Message::default();
            vote.set_msg_type(MessageType::MsgRequestVote);
            vote.from = standby as u64 + 1;
            vote.to = to as u64 + 1;
            vote.term = term + 1;
            vote.index = hand.librarians[standby].last_index();
            vote.log_term = term;
            vote.context = raft::CAMPAIGN_TRANSFER.to_vec();
            let talk = Talk {
                from: librarian_id(standby).into(),
                to: librarian_id(to).into(),
                mark,
                message: vote.encode_to_vec().into(),
                list: ListName::default(),
                copy: None,
                first: false,
            };
            let bytes = minicbor::to_vec(&talk).expect("encodes");
            let outs = hand.librarians[to].talk(hand.now[to], librarian_id(standby), &bytes);
            hand.post(to, outs);
        }
    }
    hand.deliver();
    pass(&mut hand, 1_000);
    assert!(hand.librarians[active].is_active());
    assert_eq!(hand.librarians[active].term(), term);
    for index in [active, third] {
        assert_eq!(
            hand.librarians[index].counts().refused.get("TakeOver"),
            Some(&2)
        );
    }
}

#[test]
fn two_standbys_that_call_at_once_end_in_an_ordinary_vote_and_lose_nothing() {
    let stuck_wait = 20_000;
    let mut hand = Hand::new(Settings {
        stuck_wait,
        ..Settings::default()
    });
    let stuck = hand.elect();
    let (first, second) = ((stuck + 1) % 3, (stuck + 2) % 3);
    hand.request(stuck, "crawl");
    hand.deliver();
    pass(&mut hand, stuck_wait + 1_000);
    hand.ask(first, 1, Some(librarian_id(stuck)));
    hand.ask(second, 2, Some(librarian_id(stuck)));
    hand.tick(first, 100);
    hand.tick(second, 100);
    let agreements =
        hand.deliver_where(|mail| matches!(mark(&mail.bytes), Mark::AgreeStuck { .. }));
    let mut called = Vec::new();
    for mail in agreements {
        if called.contains(&mail.to) {
            continue;
        }
        called.push(mail.to);
        let outs =
            hand.librarians[mail.to].talk(hand.now[mail.to], librarian_id(mail.from), &mail.bytes);
        hand.post(mail.to, outs);
    }
    let calls =
        hand.librarians[first].counts().stuck_calls + hand.librarians[second].counts().stuck_calls;
    assert_eq!(calls, 2, "both called before either heard of the other");
    let mut active = None;
    for _ in 0..300 {
        hand.tick_all(100);
        active = hand.active();
        if active.is_some() {
            break;
        }
    }
    let active = active.expect("an ordinary vote puts one in");
    pass(&mut hand, 2_000);
    let held = hand.librarians[active]
        .catalogue()
        .expect("running")
        .clone();
    assert!(held.crawl_of_request("crawl").is_some());
    for (index, librarian) in hand.librarians.iter().enumerate() {
        assert_eq!(librarian.catalogue(), Some(&held), "{index}");
    }
    hand.ask(active, 3, None);
    hand.deliver();
    assert_eq!(hand.leases_from(active), 1);
}

const FIRST: PeerId = [50; 32];
const SECOND: PeerId = [51; 32];

fn elect_among(hand: &mut Hand, voters: &[usize]) -> usize {
    for _ in 0..1_000 {
        for index in voters {
            hand.tick(*index, 100);
        }
        hand.deliver();
        if let Some(active) = voters
            .iter()
            .copied()
            .find(|index| hand.librarians[*index].is_active())
        {
            return active;
        }
    }
    panic!("none of {voters:?} became active");
}

fn others(hand: &Hand, gone: usize) -> Vec<usize> {
    (0..hand.librarians.len())
        .filter(|index| *index != gone)
        .collect()
}

fn elect_holding_its_first_entry(
    hand: &mut Hand,
    voters: &[usize],
    old_term: u64,
) -> (usize, Vec<Mail>) {
    let mut held = Vec::new();
    for _ in 0..1_000 {
        for index in voters {
            hand.tick(*index, 100);
        }
        held.extend(hand.deliver_where(|mail| {
            let (kind, message) = kind(&mail.bytes);
            kind == MessageType::MsgAppend
                && message.entries.iter().any(|entry| entry.term > old_term)
        }));
        if let Some(active) = voters
            .iter()
            .copied()
            .find(|index| hand.librarians[*index].is_active())
        {
            return (active, held);
        }
    }
    panic!("none of {voters:?} became active");
}

fn send_held(hand: &mut Hand, held: Vec<Mail>) {
    for mail in held {
        let outs =
            hand.librarians[mail.to].talk(hand.now[mail.to], librarian_id(mail.from), &mail.bytes);
        hand.post(mail.to, outs);
    }
    hand.deliver();
}

#[test]
fn a_cut_off_librarian_sends_no_lease_that_the_others_ended_and_handed_on() {
    let mut hand = Hand::new(Settings {
        lease_length: 2_000,
        ..Settings::default()
    });
    let old = elect_among(&mut hand, &[0, 1, 2]);
    hand.request(old, "crawl");
    hand.deliver();
    hand.ask_as(old, FIRST, 1, None);
    hand.deliver();
    let first = hand.leases_to(old, Some(FIRST));
    assert_eq!(first.len(), 1);
    hand.cut = Some(old);
    let rest = others(&hand, old);
    let new = elect_among(&mut hand, &rest);
    for _ in 0..40 {
        for index in &rest {
            hand.tick(*index, 100);
        }
        hand.deliver();
    }
    hand.ask_as(new, SECOND, 1, None);
    hand.deliver();
    let second = hand.leases_to(new, Some(SECOND));
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].fetches, first[0].fetches);
    hand.ask_as(old, FIRST, 2, None);
    hand.deliver();
    assert!(hand.librarians[old].is_active(), "it still believes it is");
    assert_eq!(
        hand.leases_to(old, Some(FIRST)).len(),
        1,
        "the lease was sent again from a copy nobody confirmed"
    );
}

#[test]
fn a_new_active_librarian_answers_only_once_its_copy_has_caught_up() {
    let mut hand = Hand::new(Settings::default());
    let old = elect_among(&mut hand, &[0, 1, 2]);
    hand.request(old, "crawl");
    hand.deliver();
    hand.ask_as(old, FIRST, 1, None);
    hand.deliver();
    let given = hand.leases_to(old, Some(FIRST)).remove(0);
    let returned = hand.librarians[old].last_index() + 1;
    hand.give_back(old, FIRST, &given, &["https://example.com/a"]);
    hand.deliver_where(|mail| mail.from == old && kind(&mail.bytes).1.commit >= returned);
    assert!(hand.answers.iter().any(|(from, to, answer)| *from == old
        && *to == FIRST
        && matches!(answer, Answer::Accepted { .. })));
    let old_term = hand.librarians[old].term();
    hand.cut = Some(old);
    let rest = others(&hand, old);
    let (new, held) = elect_holding_its_first_entry(&mut hand, &rest, old_term);
    hand.ask_as(new, FIRST, 2, None);
    hand.deliver();
    assert!(
        hand.leases_to(new, Some(FIRST)).is_empty(),
        "answered before its first entry was confirmed"
    );
    send_held(&mut hand, held);
    for _ in 0..20 {
        for index in &rest {
            hand.tick(*index, 100);
        }
        hand.deliver();
    }
    let leases = hand.leases_to(new, Some(FIRST));
    assert_eq!(leases.len(), 1);
    assert_ne!(leases[0].lease, given.lease, "a returned lease sent again");
    assert_eq!(leases[0].fetches[0].address, "https://example.com/a");
}

#[test]
fn a_peer_given_a_lease_in_the_term_before_is_sent_that_lease_and_nothing_more() {
    let mut hand = Hand::new(Settings::default());
    let old = elect_among(&mut hand, &[0, 1, 2]);
    hand.request(old, "crawl");
    hand.deliver();
    hand.ask_as(old, SECOND, 1, None);
    hand.deliver();
    let start = hand.leases_to(old, Some(SECOND)).remove(0);
    let found: Vec<String> = (0..30)
        .map(|page| format!("https://example.com/{page}"))
        .collect();
    let found: Vec<&str> = found.iter().map(String::as_str).collect();
    hand.give_back(old, SECOND, &start, &found);
    hand.deliver();
    let handed = hand.librarians[old].last_index() + 1;
    hand.ask_as(old, FIRST, 1, None);
    hand.deliver_where(|mail| {
        let (kind, message) = kind(&mail.bytes);
        mail.to == old && kind == MessageType::MsgAppendResponse && message.index >= handed
    });
    assert!(hand.leases_to(old, Some(FIRST)).is_empty());
    let old_term = hand.librarians[old].term();
    hand.cut = Some(old);
    let rest = others(&hand, old);
    let (new, held) = elect_holding_its_first_entry(&mut hand, &rest, old_term);
    hand.ask_as(new, FIRST, 2, None);
    hand.deliver();
    send_held(&mut hand, held);
    for _ in 0..50 {
        for index in &rest {
            hand.tick(*index, 100);
        }
        hand.deliver();
    }
    let leases = hand.leases_to(new, Some(FIRST));
    assert_eq!(leases.len(), 1, "{leases:?}");
    assert_eq!((leases[0].lease.number, leases[0].ask), (handed, 1));
    assert!(
        hand.librarians[new].last_index() <= handed + 1,
        "more leases proposed for a peer that holds one: {}",
        hand.librarians[new].last_index() - handed
    );
}

#[test]
fn a_lease_runs_out_by_the_length_it_was_handed_with() {
    let short = Settings {
        lease_length: 5_000,
        ..Settings::default()
    };
    let mut hand = Hand::each(vec![Settings::default(), short.clone(), short]);
    let old = elect_among(&mut hand, &[0]);
    assert_eq!(old, 0);
    hand.request(old, "crawl");
    hand.deliver();
    hand.ask_as(old, FIRST, 1, None);
    hand.deliver();
    let given = hand.leases_to(old, Some(FIRST)).remove(0);
    assert_eq!(given.lasts, 61_000);
    hand.cut = Some(old);
    let rest = others(&hand, old);
    let new = elect_among(&mut hand, &rest);
    for _ in 0..200 {
        for index in &rest {
            hand.tick(*index, 100);
        }
        hand.deliver();
    }
    let site = &hand.librarians[new].catalogue().expect("running").sites["example.com"];
    assert!(
        site.out.contains_key(&given.lease),
        "ran out by this librarian's own length"
    );
}

#[test]
fn an_ask_with_a_lower_number_than_the_one_waiting_is_ignored() {
    let mut hand = Hand::with(1, Settings::default());
    let only = elect_among(&mut hand, &[0]);
    hand.request(only, "crawl");
    hand.ask_as(only, FIRST, 1, None);
    let first = hand.leases_to(only, Some(FIRST)).remove(0);
    hand.ask_as(only, SECOND, 5, None);
    hand.ask_as(only, SECOND, 3, None);
    hand.give_back(only, FIRST, &first, &["https://example.com/a"]);
    let second = hand.leases_to(only, Some(SECOND));
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].ask, 5);
    assert!(!hand.answers.iter().any(|(_, _, answer)| matches!(
        answer,
        Answer::Refused {
            why: Why::AskedAgain,
            ..
        }
    )));
}

#[test]
fn a_crawl_request_that_meets_the_end_of_the_crawl_it_would_join_starts_a_new_one() {
    let mut hand = Hand::new(Settings::default());
    let active = hand.elect();
    hand.request(active, "first");
    hand.deliver();
    hand.ask_as(active, FIRST, 1, None);
    hand.deliver();
    let given = hand.leases_to(active, Some(FIRST)).remove(0);
    hand.give_back(active, FIRST, &given, &[]);
    hand.request(active, "second");
    hand.deliver();
    let catalogue = hand.librarians[active].catalogue().expect("running");
    let (_, crawl) = catalogue.crawl_of_request("second").expect("taken in");
    assert_eq!(crawl.id, "second");
    assert!(crawl.is_running());
    assert!(hand.answers.iter().any(|(_, _, answer)| matches!(
        answer,
        Answer::Receipt { crawl_request, crawl } if crawl_request == "second" && crawl == "second"
    )));
}

#[test]
fn a_new_active_librarian_takes_a_return_only_once_its_copy_has_caught_up() {
    let mut hand = Hand::new(Settings::default());
    let old = elect_among(&mut hand, &[0, 1, 2]);
    hand.request(old, "crawl");
    hand.deliver();
    let handed = hand.librarians[old].last_index() + 1;
    hand.ask_as(old, FIRST, 1, None);
    hand.deliver_where(|mail| mail.from == old && kind(&mail.bytes).1.commit >= handed);
    let given = hand.leases_to(old, Some(FIRST)).remove(0);
    let old_term = hand.librarians[old].term();
    hand.cut = Some(old);
    let rest = others(&hand, old);
    let (new, held) = elect_holding_its_first_entry(&mut hand, &rest, old_term);
    hand.give_back(new, FIRST, &given, &[]);
    hand.deliver();
    send_held(&mut hand, held);
    for _ in 0..20 {
        for index in &rest {
            hand.tick(*index, 100);
        }
        hand.deliver();
    }
    let answers: Vec<&Answer> = hand
        .answers
        .iter()
        .filter(|(from, to, _)| *from == new && *to == FIRST)
        .map(|(_, _, answer)| answer)
        .collect();
    assert!(
        matches!(answers[..], [Answer::Accepted { lease, .. }] if *lease == given.lease),
        "{answers:?}"
    );
}

#[test]
fn a_librarian_that_cannot_send_or_take_a_whole_copy_says_so() {
    let mut hand = Hand::new(Settings {
        compact_after: 4,
        most_talk: 2_048,
        most_copy: 1_024,
        ..Settings::default()
    });
    let active = hand.elect();
    let starved = (active + 1) % 3;
    hand.cut = Some(starved);
    for number in 0..60 {
        hand.request(active, &format!("crawl-{number}"));
        hand.deliver();
    }
    hand.cut = None;
    pass(&mut hand, 3_000);
    assert!(hand.librarians[active].counts().whole_copies_too_large > 0);
    assert!(hand.librarians[starved].applied() < hand.librarians[active].applied());
    let talk_of = |length: usize| {
        let talk = Talk {
            from: librarian_id(active).into(),
            to: librarian_id(starved).into(),
            mark: Mark::AskStuck {
                term: u64::MAX,
                last_lease: LeaseId {
                    number: u64::MAX,
                    ..LeaseId::default()
                },
            },
            message: vec![0; length].into(),
            list: ListName::default(),
            copy: None,
            first: false,
        };
        minicbor::to_vec(&talk).expect("encodes")
    };
    let too_large = |hand: &Hand| {
        hand.librarians[starved]
            .counts()
            .refused
            .get("too large")
            .copied()
    };
    for (length, refused) in [(2_048, None), (2_049, Some(1))] {
        let outs = hand.librarians[starved].talk(
            hand.now[starved],
            librarian_id(active),
            &talk_of(length),
        );
        assert!(outs.is_empty());
        assert_eq!(
            too_large(&hand),
            refused,
            "a message of {length} bytes, measured as its sender measures it"
        );
    }
}

#[test]
fn an_active_librarian_that_steps_back_hands_over_to_the_other_when_the_next_is_away() {
    for cut_before in [true, false] {
        let mut hand = Hand::new(Settings::default());
        let active = elect_among(&mut hand, &[0, 1, 2]);
        let (next, other) = ((active + 1) % 3, (active + 2) % 3);
        if cut_before {
            hand.cut = Some(next);
            pass(&mut hand, 6_000);
        }
        let outs = hand.librarians[active].step_back(hand.now[active]);
        hand.cut = Some(next);
        hand.post(active, outs);
        hand.deliver();
        pass(&mut hand, if cut_before { 2_000 } else { 12_000 });
        assert!(
            hand.librarians[other].is_active(),
            "cut before: {cut_before}"
        );
        assert!(!hand.librarians[active].is_active());
    }
}

#[test]
fn a_standby_that_takes_a_whole_copy_with_pages_waiting_counts_the_wait_from_then() {
    let stuck_wait = 20_000;
    let mut hand = Hand::new(Settings {
        stuck_wait,
        compact_after: 2,
        ..Settings::default()
    });
    let active = hand.elect();
    let (behind, third) = ((active + 1) % 3, (active + 2) % 3);
    let starve = |hand: &mut Hand, length: Time| {
        for _ in 0..length / 100 {
            for index in 0..3 {
                hand.tick(index, 100);
            }
            hand.deliver_where(|mail| {
                mail.to == behind && kind(&mail.bytes).0 == MessageType::MsgAppend
            });
        }
    };
    starve(&mut hand, stuck_wait);
    for number in 0..4 {
        hand.request(active, &format!("crawl-{number}"));
        hand.deliver_where(|mail| {
            mail.to == behind && kind(&mail.bytes).0 == MessageType::MsgAppend
        });
    }
    starve(&mut hand, stuck_wait + 1_000);
    assert!(hand.librarians[behind].applied() < hand.librarians[third].applied());
    pass(&mut hand, 1_000);
    assert_eq!(
        hand.librarians[behind].catalogue(),
        hand.librarians[third].catalogue(),
        "caught up by a whole copy"
    );
    hand.ask(behind, 1, Some(librarian_id(active)));
    pass(&mut hand, 1_000);
    assert_eq!(hand.librarians[behind].counts().stuck_questions, 0);
    assert!(hand.librarians[active].is_active());
}

#[test]
fn an_active_librarian_that_is_handing_over_answers_nothing_it_held() {
    let mut hand = Hand::new(Settings::default());
    let active = hand.elect();
    hand.request(active, "crawl");
    hand.deliver();
    let receipts = |hand: &Hand| {
        hand.answers
            .iter()
            .filter(|(from, _, answer)| *from == active && matches!(answer, Answer::Receipt { .. }))
            .count()
    };
    assert_eq!(receipts(&hand), 1);
    hand.request(active, "crawl");
    let outs = hand.librarians[active].step_back(hand.now[active]);
    hand.post(active, outs);
    let call = hand.deliver_where(|mail| kind(&mail.bytes).0 == MessageType::MsgTimeoutNow);
    assert_eq!(call.len(), 1);
    assert!(hand.librarians[active].is_active());
    assert_eq!(receipts(&hand), 1, "answered while handing over");
    send_held(&mut hand, call);
    assert!(!hand.librarians[active].is_active());
    assert_eq!(receipts(&hand), 1);
    assert!(hand.answers.iter().any(|(from, _, answer)| *from == active
        && matches!(
            answer,
            Answer::Refused {
                why: Why::NotActive { .. },
                ..
            }
        )));
}

#[test]
fn a_lease_whose_running_out_is_proposed_is_not_sent_again() {
    let mut hand = Hand::new(Settings {
        lease_length: 2_000,
        ..Settings::default()
    });
    let active = hand.elect();
    hand.request(active, "crawl");
    hand.deliver();
    hand.ask_as(active, FIRST, 1, None);
    hand.deliver();
    assert_eq!(hand.leases_to(active, Some(FIRST)).len(), 1);
    let ending = hand.librarians[active].last_index() + 1;
    let hold = |mail: &Mail| {
        let (kind, message) = kind(&mail.bytes);
        mail.to == active && kind == MessageType::MsgAppendResponse && message.index >= ending
    };
    hand.tick(active, 3_300);
    hand.deliver_where(hold);
    assert_eq!(hand.librarians[active].last_index(), ending);
    hand.ask_as(active, FIRST, 2, None);
    hand.deliver_where(hold);
    assert_eq!(
        hand.leases_to(active, Some(FIRST)).len(),
        1,
        "a lease that is being ended was sent again"
    );
}

#[test]
fn a_lease_proposed_before_a_handover_and_held_during_it_is_answered_and_kept_by_the_next() {
    let mut hand = Hand::new(Settings::default());
    let active = hand.elect();
    hand.request(active, "crawl");
    hand.deliver();
    let handed = hand.librarians[active].last_index() + 1;
    hand.ask_as(active, FIRST, 1, None);
    let held = hand.deliver_where(|mail| {
        let (kind, message) = kind(&mail.bytes);
        mail.to == active && kind == MessageType::MsgAppendResponse && message.index >= handed
    });
    assert_eq!(hand.librarians[active].last_index(), handed);
    assert!(hand.leases_to(active, Some(FIRST)).is_empty());
    let outs = hand.librarians[active].step_back(hand.now[active]);
    hand.post(active, outs);
    for mail in held {
        let outs =
            hand.librarians[mail.to].talk(hand.now[mail.to], librarian_id(mail.from), &mail.bytes);
        hand.post(mail.to, outs);
    }
    let call = hand.deliver_where(|mail| kind(&mail.bytes).0 == MessageType::MsgTimeoutNow);
    assert_eq!(call.len(), 1);
    assert!(hand.librarians[active].is_active(), "still handing over");
    let first = hand.leases_to(active, Some(FIRST));
    assert_eq!(first.len(), 1, "answered once a quorum held it");
    assert_eq!(first[0].lease.number, handed);
    send_held(&mut hand, call);
    assert!(!hand.librarians[active].is_active());
    let next = hand.active().expect("the next is active");
    pass(&mut hand, 2_000);
    hand.ask_as(next, SECOND, 1, None);
    pass(&mut hand, 2_000);
    for given in hand.leases_to(next, Some(SECOND)) {
        assert!(
            given
                .fetches
                .iter()
                .all(|fetch| !first[0].fetches.contains(fetch)),
            "an address of the answered lease handed to another peer"
        );
    }
    hand.ask_as(next, FIRST, 2, None);
    pass(&mut hand, 2_000);
    let again = hand.leases_to(next, Some(FIRST));
    assert_eq!(again.len(), 1, "the next does not hold the lease");
    assert_eq!(again[0].lease.number, handed);
}

#[test]
fn a_peer_in_line_stays_there_while_its_librarian_is_handing_over() {
    let mut hand = Hand::new(Settings::default());
    let active = hand.elect();
    hand.request(active, "crawl");
    hand.deliver();
    hand.ask_as(active, FIRST, 1, None);
    hand.deliver();
    let first = hand.leases_to(active, Some(FIRST)).remove(0);
    hand.ask_as(active, SECOND, 1, None);
    hand.deliver();
    assert!(hand.leases_to(active, Some(SECOND)).is_empty());
    let returned = hand.librarians[active].last_index() + 1;
    hand.give_back(active, FIRST, &first, &["https://example.com/a"]);
    let held = hand.deliver_where(|mail| {
        let (kind, message) = kind(&mail.bytes);
        mail.to == active && kind == MessageType::MsgAppendResponse && message.index >= returned
    });
    let outs = hand.librarians[active].step_back(hand.now[active]);
    hand.post(active, outs);
    for mail in held {
        let outs =
            hand.librarians[mail.to].talk(hand.now[mail.to], librarian_id(mail.from), &mail.bytes);
        hand.post(mail.to, outs);
    }
    let call = hand.deliver_where(|mail| kind(&mail.bytes).0 == MessageType::MsgTimeoutNow);
    assert_eq!(call.len(), 1);
    assert!(hand.librarians[active].is_active(), "still handing over");
    assert!(
        hand.librarians[active]
            .catalogue()
            .is_some_and(|catalogue| catalogue.has_waiting_with_room()),
        "the return was committed during the handover"
    );
    assert!(
        !hand.answers.iter().any(|(from, to, answer)| *from == active
            && *to == SECOND
            && matches!(answer, Answer::Refused { .. })),
        "a peer in line was sent away while the handover could still be called off"
    );
}
