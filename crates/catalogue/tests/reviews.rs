use owc_catalogue::disk::PretendDisk;
use owc_catalogue::pretend::librarian_id;
use owc_catalogue::{
    Answer, Ask, CrawlRequest, Input, Librarian, Mark, Out, Pace, PeerId, Settings, Shelf, Talk,
    Time, Why,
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
    answers: Vec<(usize, Answer)>,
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
        let line: Vec<PeerId> = (0..count).map(librarian_id).collect();
        let librarians = (0..count)
            .map(|index| {
                Librarian::start(
                    line[index],
                    &line,
                    Shelf::whole_row(),
                    settings.clone(),
                    PretendDisk::new(),
                    index as u64 + 1,
                    0,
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
                Out::Answer { answer, .. } => self.answers.push((from, answer)),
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
        let ask = Ask {
            peer: PEER.into(),
            member: PEER.into(),
            minimum: 0,
            most_pace: Pace::per_second(1),
            site: "example.com".to_owned(),
            number,
            none_from: none_from.map(Into::into),
        };
        self.input(index, PEER, &Input::Ask(ask));
    }

    fn leases_from(&self, index: usize) -> usize {
        self.answers
            .iter()
            .filter(|(from, answer)| *from == index && matches!(answer, Answer::Lease(_)))
            .count()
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
    assert!(hand.answers.iter().any(|(from, answer)| *from == old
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
