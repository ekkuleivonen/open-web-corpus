---
id: 68
title: "A shelf's librarians agree by Raft"
status: decided
topics: [crawling]
summary: "The three librarians of a shelf keep its catalogue in step with Raft, using the raft-rs library, and not with rules of our own. A change counts once a quorum of them have written it down. Our own code says what each change means."
---

# 68. A shelf's librarians agree by Raft

Keeping three copies of a catalogue the same, across peers that stop, start again and are cut off from each other, is a problem with well-known traps. We wrote rules of our own for it, and two reviews broke them: a copy that arrived late undid a change that had been confirmed, two librarians were active at once while a third was brought in, and a standby confirmed for an old active librarian after it had voted for a new one. Each of these is a trap that **Raft**, a method for exactly this problem, has a rule for, and Raft's rules have been proved and run in many databases for years.

**Raft keeps the copies in step.** A shelf's librarians use Raft for two things only: that all of them hold the same numbered changes, and that one of them at a time is active. We use the `raft` library of the TiKV project (raft-rs), which has no network, disk or clock of its own. Our code hands it the messages and tells it when time passes, so the same code runs between real peers and in the pretend network.

**Our own code says what a change means:** crawl requests, to-do lists, leases, the rate of each site, boards and postings ([decision 64](064-work-is-posted-on-boards.md)).

**A quorum has it first.** The active librarian acts on a change only once a quorum of the shelf's librarians have written it down: two of three, both of two, the one of one. This is the rule of [decision 63](063-a-standby-has-it-first.md), in Raft's words.

**The active one is voted in.** When the active librarian is gone, the others vote, and one that holds every change that was acted on wins. It is not the next in a fixed line. A librarian that was cut off and comes back does not disturb the others.

**The three change only with the list.** A new fixed list of reliable peers is the only thing that changes a shelf's librarians ([decision 73](073-only-the-list-changes-a-shelfs-librarians.md)). The old ones stop, and the new ones take the catalogue and start it again by Raft under that list. Raft's own way of changing who takes part is not used, and nothing is signed by two librarians.

**Changes of our own on top.**

- **A stuck active librarian.** Raft replaces one that has gone silent, not one that answers and hands out no work. A peer that asked the active librarian for work and got none tells a standby. A standby that has heard so, and sees in its own copy that pages wait and no work went out for ten minutes, calls a vote.
- **Stepping back.** An active librarian over its bandwidth offer hands the role to another and stays on.

**A lease says how long it lasts.** No two peers compare their clocks. A fetching peer counts a lease from the moment it asked, which is before the librarian handed it out, so the peer always stops first. A librarian that becomes active treats every lease it finds as running for a whole lease from that moment.

**A lowered rate takes a lease to arrive.** Leases already out keep their pace until they end: a lease lasts a minute and one gap at its pace, so a slow one lasts longer than a minute. Calling them back would be a mechanism of its own, for something rare.

**What our code checks before Raft sees a message.** Raft trusts those that take part. So a message is handed to it only when its sender is one of the shelf's librarians, known by its peer key, and the message is whole and within its size. A shelf's librarians, for this, are those the last fixed list it holds gives for the shelf. Each shelf runs so that a fault in one stops that shelf on that peer, and not the peer.

**What must be on disk.** A librarian writes down which vote it gave and every change it holds before it answers, so that after a restart it remembers what it promised.

**Who comes back, and losing two.** A librarian that a list left out and that comes back does not take its place again. It is a reliable peer like any other, and may be worked out as a librarian again from a later list. One that was away and is still on the list still has its place. When two of a shelf's three librarians are lost at once, the one that is left cannot act. Once a list that leaves the lost ones out is fixed, the librarians it gives go on with the newest copy they got ([decision 73](073-only-the-list-changes-a-shelfs-librarians.md)). The last changes that were acted on may be missing from it, so some work can be done twice.

Proposed, the details:

- The library is pinned to a commit, as it has had no release since 2023 and is still worked on.
- A whole copy of a catalogue is sent in pieces, and not as one message.

Weaknesses named, and not built against:

- One dishonest librarian of a shelf's three can stop that shelf, force votes, and while it is active hand out work faster than a site's rate or hold it back. It can also make the shelf's catalogue start empty or be replaced, with a whole copy or a first change it made up. That loses the running crawls, to-do lists and rates of the shelf's sites, and the loss lasts after it stops being a librarian. It never loses a capture, and it cannot forge a crawl request, a capture or a removal. This is the weakness already named in [crawling](../architecture/crawling.md), for a shelf where it was for a site.
