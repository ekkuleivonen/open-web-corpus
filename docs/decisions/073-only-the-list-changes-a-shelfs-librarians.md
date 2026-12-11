---
id: 73
title: "Only the list changes a shelf's librarians"
status: decided
topics: [crawling]
summary: "A shelf's librarians are the ones the list of reliable peers gives, and nothing else changes them. A librarian the list leaves out hands over to the new ones and stops. Where it cannot, the librarians the list gives compare their copies of the catalogue and start again from the newest. A start-again can set a catalogue back, and the peers holding a site's parts put its list of parts right."
---

# 73. Only the list changes a shelf's librarians

A shelf's librarians used to change in two ways: a new list of reliable peers gave a new three, and two librarians brought in a new third by themselves when one had been gone for an hour. The second way put a librarian on a shelf that only the other two knew of. A librarian that had fallen behind then met a peer it had never heard of, with nothing but that peer's word that it belonged, and a shelf could stop for good.

**The list is the only thing that changes them.** A shelf's librarians are the ones worked out from the shelf's name and the list of reliable peers ([decision 62](062-every-role-is-worked-out.md)). Every peer holds the list and works out the same three, so nobody takes anybody's word for who they are. Two librarians no longer bring in a third by themselves. When one of the three is gone, the shelf runs on two until a list leaves the lost one out: one or two shifts, 6 to 12 hours. A librarian that was away and is still on the list still has its place when it comes back.

**Who a librarian listens to.** A librarian hands a message to Raft only when its sender is written in its own copy of the catalogue as one of the shelf's librarians, or is one of those the list it holds gives for the shelf. A peer with no copy yet listens only to those the list gives.

**A new list is a handover.** When a new list gives a shelf other librarians, the ones that were there bring the new ones in, one change at a time, by Raft's own change of members: a new one first takes a copy of the catalogue, and then takes its place. A librarian the list has left out does this one last job and hands out no new work. If it is the active one, it hands that role to a librarian the list keeps. Where the list keeps none of them, the crawls of the shelf's sites pause for as long as the copy takes. Once the librarians the list gives hold the catalogue, the ones left out stop. Nothing is set back and no work is done twice.

**Starting again, when a handover cannot happen.** If the librarians the list gives for a shelf have not been brought in an hour after the list came into force, they start again by themselves:

1. Each tells the others the newest catalogue it holds, or that it holds none.
2. The newest wins: the one started again under the latest list, and among those the one with the latest change. The others take a copy of it.
3. They wait five minutes for all of them to answer. After that a quorum of them is enough: two of three, both of two, the one of one.
4. The catalogue they start carries the number of the list it started under. Every message between librarians names it. A message from before the start-again is refused, and a copy from before it always loses to one from after it. A peer shows that a shelf started again with the list, which every peer can check.

So there is no "one that is left". Whoever the list gives compares copies, and a librarian that was cut off while the others changed, and comes back with an old copy, either is not on the list and stops, or is on it and takes the newer copy.

**A start-again can set a catalogue back.** If the librarian with the newest copy does not answer within the wait, the others start from an older one, and the changes after it are gone when it comes back: its copy is from before the start-again and loses. Pages may then be fetched twice. A capture is never lost by it, because captures are with the peers that hold the parts.

**The holders put the list of parts right.** A catalogue also says which parts a site has and which peers hold them ([decision 70](070-part-size-and-splitting.md)). After a start-again, each peer that holds parts of the shelf's sites tells the librarians what it holds, and where the holders' word is newer than the catalogue, the librarians take it. Until then a holder refuses a stretch it does not hold as the catalogue lists it, and a query fails loudly and returns no wrong rows ([decision 71](071-finding-every-part.md)). So the list of parts can be made again from the data, also when all of a shelf's librarians were lost. This is built with the list of parts, and not with the change of librarians.

Proposed, the numbers: an hour before the librarians the list gives start again, and five minutes for all of them to answer. The hour is a setting in the network record, in the place of the hour after which two librarians brought in a third.

**What it costs.** A shelf that has lost one librarian runs on two for one or two shifts, where it was an hour. If it loses a second in that time, its crawls pause until a list has left both out, and an hour more. Two numbers shorten this when measurement shows shelves pausing: more librarians for a shelf, so that it lives through two losses, and shorter shifts. Neither is changed now.

Weaknesses named, and not built against:

- A start-again that leaves out the newest copy fetches pages again, and more than a few when the copy it starts from is old.
- Two healthy librarians that a list leaves out because of a bad measurement cost a handover, and no more.
