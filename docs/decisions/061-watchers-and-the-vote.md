---
id: 61
title: "Watchers measure, and a vote makes the list"
status: decided
topics: [peers, admin]
summary: "Up to seven watchers check which peers are online. A fixed rule turns their notes into the list of reliable peers, and the list counts once at least two-thirds of the shift's watchers have signed it. Nobody chooses, and admins have no part in it. An owner can restart the list after a disaster."
---

# 61. Watchers measure, and a vote makes the list

The list of reliable peers ([decision 43](043-reliable-peers-ranking.md)) decides who does the network's chores. So whoever wrote it could give those chores to their friends. Nobody writes it: watchers measure, a rule decides, and a vote makes everyone hold the same list.

**Shifts.** Time is cut into shifts, 6 hours to start with, each with a number. One list of reliable peers is in force for a shift.

**Watchers only collect.** A shift has up to seven watchers. Each of them asks every peer whether it is there, at random moments, and at the end of the shift signs one note of what it saw. Its note says nothing about itself. A watcher chooses nothing. A peer never reports its own time online: every peer wants to look reliable, so its own word could not change the result.

**The middle value counts.** A peer's time online in a shift is the middle value of what the watchers' notes say. So one watcher that lies, in either direction, cannot move it past what the honest ones saw.

**A rule makes the list.** The ranking of decision 43, worked out from the notes, gives the next list. It is the same rule for the whole network, and anyone holding the notes can work it out again and get the same list.

**A vote makes it count.** At the end of a shift the watchers first swap their notes, so that they all hold the same ones. Then each works out the next list and signs it, once. A list counts once at least two-thirds of the shift's watchers have signed the same one: two of three, five of seven. A watcher signs one list for a shift and no more, so two different lists cannot both count, and a watcher that signs two has shown that it cheated. Watchers that still held different notes sign different lists, and the vote fails.

**When a vote fails,** the list in force stays for another shift, and the next shift's watchers try again. Where a network has more reliable peers than a shift has watchers, the next shift has another number and so other watchers ([decision 62](062-every-role-is-worked-out.md)). So such a network recovers by itself when it loses some of its reliable peers: sooner or later a shift draws enough watchers that are there, and they vote in a list without the lost ones. Meanwhile every site with two of its three librarians carries on.

**Day 0.** The peer that creates a network holds every role: it is the only reliable peer, the only watcher, and every site's librarian. While a network has one watcher, nobody can check that watcher, and it stays on the list: its signature on each list is all there is. From the second watcher on, each is checked by the others. As peers arrive and climb the ranking, the same rules spread the roles out.

**A restart, after a disaster.** If so many reliable peers are lost at once that no shift can gather two-thirds of its watchers, no list is ever voted in again. In a large network that takes losing most of them. In a small one, where every reliable peer is a watcher on every shift, it takes more than a third: two of three, or three of seven. The peers that are left cannot tell that from being cut off themselves, and if they carried on alone, a network split in two would become two networks, each crawling the same sites at full rate. So someone outside has to say the others are gone: an owner signs a new first list, as on day 0. The catalogues and the data stay as they are. It is the one thing in all of this a person does.

**Admins have no part in it.** They approve and remove members and remove content. They do not measure peers, write the list or pick who does a chore.

Proposed, the details:

- A shift's watchers are among the reliable peers, at most one from each member. Where fewer than seven members have a reliable peer, one member's peers fill the places that are left, up to seven.
- A list names its shift, the fingerprint of the list before it, and the notes it was worked out from: those of every shift since that list. The notes are kept in the shared state for as long as the ranking counts them.
- A peer that was away follows the lists from the last one it holds, checking each one's signatures against the watchers worked out from the one before.
- An owner's peer makes the restart list from the peers that answer it.
- How many watchers a shift has and how long a shift lasts are settings in the network record.

Weaknesses named, and not built against:

- More than a third of a shift's watchers can make its vote fail. In a network with more reliable peers than watchers, the next shift has other watchers, which they cannot choose.
- An owner can restart the list when no disaster has happened, and so name the reliable peers. Every peer sees that it happened.
