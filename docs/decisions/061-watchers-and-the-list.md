---
id: 61
title: "Watchers measure, and every peer works out the list"
status: decided
topics: [peers, admin]
summary: "Up to seven watchers check which peers are online and publish a note each shift. Every peer holds the notes and works out the list of reliable peers from them by a fixed rule. The list changes only when notes from at least two-thirds of the shift's watchers are there. Nobody chooses, and admins have no part in it. An owner can restart the list after a disaster."
---

# 61. Watchers measure, and every peer works out the list

The list of reliable peers ([decision 43](043-reliable-peers-ranking.md)) decides who does the network's chores. So whoever wrote it could give those chores to their friends. Nobody writes it: watchers measure, and a rule that every peer runs decides.

**Shifts.** Time is cut into shifts, 6 hours to start with, each with a number. One list of reliable peers is in force for a shift.

**Watchers only publish what they saw.** A shift has up to seven watchers. Each of them asks every peer whether it is there, at random moments, and at the end of the shift signs one note of what it saw and publishes it. Its note says nothing about itself. A watcher chooses nothing, and it does nothing else. A peer never reports its own time online: every peer wants to look reliable, so its own word could not change the result.

**The middle value counts.** A peer's time online in a shift is the middle value of what the watchers' notes say. So one watcher that lies, in either direction, cannot move it past what the honest ones saw.

**Every peer works out the list.** Every peer holds the notes ([decision 66](066-every-peer-announces-itself.md)), and runs the ranking of decision 43 on them. It is the same rule for the whole network, so peers that hold the same notes get the same list. Nobody signs the list, and there is no vote on it.

**Peers that hold different notes notice.** Every message about a site's catalogue names the number and the fingerprint of the list it was worked out from. Two peers whose lists differ swap the notes they hold, and then they agree.

**The list changes only with two-thirds of the notes.** A new list is worked out only when notes from at least two-thirds of the shift's watchers are there: two of three, five of seven. This is what keeps a split network safe. A side that holds only a few of the watchers would otherwise find every peer on the other side offline, make a list of its own and pick librarians of its own for every site, and so would the other side, and every site would be fetched at twice its rate. With the rule, the smaller side never has enough notes. It keeps the list it had, and its crawls pause.

**When too few notes come,** the list in force stays for another shift. Where a network has more reliable peers than a shift has watchers, the next shift has another number and so other watchers ([decision 62](062-every-role-is-worked-out.md)). So such a network recovers by itself when it loses some of its reliable peers: sooner or later a shift draws enough watchers that are there, and the list that follows leaves the lost ones out. Meanwhile every site with two of its three librarians carries on.

**Day 0.** The peer that creates a network holds every role: it is the only reliable peer, the only watcher, and every site's librarian. While a network has one watcher, nobody can check that watcher, and it stays on the list. From the second watcher on, each is checked by the others. As peers arrive and climb the ranking, the same rules spread the roles out. A lab where one person runs every machine starts the same way, and needs nothing of its own.

**A restart, after a disaster.** If so many reliable peers are lost at once that no shift can gather notes from two-thirds of its watchers, the list never changes again. In a large network that takes losing most of them. In a small one, where every reliable peer is a watcher on every shift, it takes more than a third: two of three, or three of seven. The peers that are left cannot tell that from being cut off themselves. So someone outside has to say the others are gone: an owner signs a new first list. The catalogues and the data stay as they are. It is the one thing in all of this a person does.

**Admins have no part in it.** They approve and remove members and remove content. They do not measure peers, write the list or pick who does a chore.

Proposed, the details:

- A shift's watchers are among the reliable peers, at most one from each member. Where fewer than seven members have a reliable peer, one member's peers fill the places that are left, up to seven.
- A watcher publishes one note for a shift. Where two different notes from one watcher turn up for the same shift, neither counts, and the two together show that it cheated.
- A note also says, for each peer, what its announcement offered and whether it was open when the watcher checked. The list carries the middle value of those, so every peer ranks with the same numbers.
- A new ranking is worked out from the ranking before it and the shift's notes, and from nothing older. So a peer keeps the notes of the last few shifts and no more.
- A note that arrives late changes the list of the peers it reaches, and they swap notes with the others as above.
- An owner's peer makes the restart list from the peers that answer it.
- How many watchers a shift has and how long a shift lasts are settings in the network record. A test network sets a shift to a minute.

Not settled: how a peer that is new, or was away for a long time, learns which list is in force without working through every shift it missed. Proposed: it takes the list and the ranking from the peers it connects to, and where they differ, from most of them. A peer that was away for a short time works through the shifts it missed.

Weaknesses named, and not built against:

- More than a third of a shift's watchers can keep the list from changing, by publishing nothing. In a network with more reliable peers than watchers, the next shift has other watchers, which they cannot choose.
- An owner can restart the list when no disaster has happened, and so name the reliable peers. Every peer sees that it happened.
- A network that stays split for days. The larger side's list comes to leave out the peers of the smaller side, and it picks new librarians for the sites those kept. The smaller side keeps its old list, and where it holds two of a site's three old librarians, it goes on fetching that site. Both sides then fetch it. What we would do: a list that has not changed for a stated time stops counting, so the smaller side's librarians stop.
