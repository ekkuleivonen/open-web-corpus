---
id: 61
title: "Watchers measure, and a vote makes the list"
status: decided
topics: [peers, admin]
summary: "Up to seven watchers check which peers are online. A fixed rule turns their notes into the list of reliable peers, and the list counts once at least two-thirds of the watchers have signed it. Nobody chooses, and admins have no part in it. An owner can restart the list after a disaster."
---

# 61. Watchers measure, and a vote makes the list

The list of reliable peers ([decision 43](043-reliable-peers-ranking.md)) decides who does the network's chores. So whoever wrote it could give those chores to their friends. Nobody writes it: watchers measure, a rule decides, and a vote makes everyone hold the same list.

**Shifts.** Time is cut into shifts, 6 hours to start with, each with a number. One list of reliable peers is in force for a shift.

**Watchers only collect.** A shift has up to seven watchers. Each of them asks every peer whether it is there, at random moments, and at the end of the shift signs one note of what it saw. A watcher chooses nothing. A peer never reports its own time online: every peer wants to look reliable, so its own word could not change the result.

**The middle value counts.** A peer's time online in a shift is the middle value of what the watchers' notes say. One watcher that lies, in either direction, changes nothing.

**A rule makes the list.** The ranking of decision 43, worked out from the notes, gives the next list. It is the same rule for the whole network, and anyone holding the notes can work it out again and get the same list.

**A vote makes it count.** Each watcher works out the next list from the notes it holds and signs it. A list counts once at least two-thirds of the shift's watchers have signed the same one: two of three, five of seven. Watchers that hold different notes get different lists, so they swap notes and sign again. Two different lists cannot both count unless a third of the watchers sign both, and a watcher that signs two has shown it.

**When a vote fails,** the list in force stays for another shift. The next shift has another number, so it has other watchers ([decision 62](062-every-role-is-worked-out.md)), and they try again. So a network that loses some of its reliable peers recovers by itself: sooner or later a shift draws enough watchers that are there, and they vote in a list without the lost ones. Meanwhile every site with two of its three librarians carries on.

**Day 0.** The peer that creates a network holds every role: it is the only reliable peer, the only watcher, and every site's librarian. Nothing special is built for the start. As peers arrive and climb the ranking, the same rules spread the roles out.

**A restart, after a disaster.** If most of the reliable peers are lost at once, no shift ever draws enough watchers that are there. The peers that are left cannot tell that from being cut off themselves, and if they carried on alone, a network split in two would become two networks, each crawling the same sites at full rate. So someone outside has to say the others are gone: an owner signs a new first list, as on day 0. The catalogues and the data stay as they are. It is the one thing in all of this a person does.

**Admins have no part in it.** They approve and remove members and remove content. They do not measure peers, write the list or pick who does a chore.

Proposed, the details:

- A shift's watchers are among the reliable peers, at most one from each member. Where fewer than seven members have a reliable peer, one member's peers fill the places that are left, up to seven.
- A list names its shift, the fingerprint of the list before it, and the notes it was worked out from: those of every shift since that list. The notes are kept in the shared state for as long as the ranking counts them.
- A peer that was away follows the lists from the last one it holds, checking each one's signatures against the watchers worked out from the one before.
- An owner's peer makes the restart list from the peers that answer it.
- How many watchers a shift has and how long a shift lasts are settings in the network record.

Weaknesses named, and not built against:

- A third of a shift's watchers can make its vote fail. The next shift has other watchers, which they cannot choose.
- An owner can restart the list when no disaster has happened, and so name the reliable peers. Every peer sees that it happened.
