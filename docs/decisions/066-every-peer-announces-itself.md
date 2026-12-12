---
id: 66
title: "Every peer announces itself, and every peer holds the announcements"
status: decided
topics: [peers, networking]
summary: "Each peer signs a short announcement of how to reach it and what it offers, and a new one whenever that changes. Every peer holds the newest announcement of every other peer, the ranking in force, and the watchers' notes and the fixed lists of the last few shifts. So any peer can reach any other, and work out each new list of reliable peers, without asking. A peer that has just joined, or was away for a long time, is handed all of it by the first peer it reaches, or told where to get it."
---

# 66. Every peer announces itself, and every peer holds the announcements

To take a lease, a peer has to reach a site's librarian. To work out who that is, it needs the list of reliable peers, and what each of them offers. All of it comes from one thing.

**An announcement.** A peer signs a short statement about itself with its peer key:

- who it is: its peer id and its member id
- how to reach it: its network addresses if it is an open peer, or the open peers that hold its lines if it is not, and its reach
- what it offers: storage, bandwidth, cores, memory, whether it has a browser it can use, and its site minimum
- how much storage it is using
- a number that goes up with each announcement, so the newest one wins

It signs a new one at once whenever how to reach it or what it offers changes, such as its network address. For the storage it is using alone, it signs a new one no more than once a shift. *(Proposed: once a shift.)*

**Every peer holds every announcement.** A peer passes on each new announcement to its neighbours, as it does the rest of what every peer holds, and keeps the newest one of every peer. So a peer that needs to reach another looks it up, and a changed address is known across the network within about half a minute. *(Proposed: the time.)* A librarian whose address changes is not missing for hours.

**Every peer holds the ranking in force and the watchers' notes too,** and works out the list of reliable peers from them ([decision 61](061-watchers-and-the-list.md)). It keeps the fixed lists of the last few shifts. **And the map of shelves** ([decision 67](067-sites-share-a-shelf.md)).

**A peer that has just joined, or was away for a long time,** is handed all of this by the first peer it reaches, or told where to get it ([decision 72](072-a-network-grows-from-one-peer.md)).

**It is passed from neighbour to neighbour.** A peer does not connect to every other peer to hear the news ([decision 69](069-a-peer-keeps-a-few-neighbours.md)).

**This narrows decision 24.** Nothing large is copied to every peer just in case: not the corpus, and not a shelf's catalogue. What every peer needs in order to find the others is small, and every peer holds it.

**What it costs.** An announcement is about half a kilobyte. Ten thousand peers come to about 5 MB on each peer, and a trickle of changes.

**The `peers` table** has one row for each peer's newest announcement, with what the watchers measured beside it. Every peer holds both, so any peer answers it. How many fetches a peer has made is not in it: that is counted from `captures`.

**Every member can see how to reach every peer.** An open peer's network address is in its announcement, beside its member id. Before, a member learned it by having their peer connect. We do not claim anonymity ([decision 37](037-member-key.md)), and we say so in [networking](../architecture/networking.md).

Weaknesses named, and not built against:

- At a million peers the announcements would come to about 500 MB on every peer, and a peer that slept for a week would have much to catch up on. What we would do then: reliable peers hold all of them, and the others ask for the ones they need.
- What a peer offers is its own word, as before ([crawling](../architecture/crawling.md)).
