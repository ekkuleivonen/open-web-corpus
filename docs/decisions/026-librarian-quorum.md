---
id: 26
title: "Librarians need a quorum"
status: decided
topics: [crawling, peers]
summary: "A shelf of sites has three librarians from different members, and peers that offer more bandwidth keep more catalogues. Two of three are needed to hand out work, to replace a stuck active one, and to bring in a new third. Where a network has fewer than three reliable peers, a shelf has the librarians there are."
---

# 26. Librarians need a quorum

Sites share a shelf ([decision 67](067-sites-share-a-shelf.md)), and a shelf has three librarians, which belong to three different members: the first three in the shelf's ranking of reliable peers that are open peers, passing over a peer whose member already has one. Every peer that fetches a site has to reach its librarians, and only an open peer can be reached by every other peer whatever router that peer is behind ([decision 38](038-direct-connections.md)). Where that leaves a place empty, the ranking is gone down again: first taking peers that are not open, still from members that have none of the three, and then any reliable peer. The ranking is weighted by the bandwidth each peer offers, so bigger peers keep more catalogues: bandwidth is what keeping a catalogue costs. So where fewer than three members have a reliable peer, one member's peers fill the places that are left. They are worked out from the shelf's name and the list, like every role ([decision 62](062-every-role-is-worked-out.md)). One of the three is active, and it hands out work only once a quorum of them have written the change down ([decision 63](063-a-standby-has-it-first.md)). If the network splits, the side with one pauses the sites of that shelf.

How the three keep the catalogue in step, and how one takes over from another, is Raft's ([decision 68](068-librarians-agree-by-raft.md)). Two of the three can act together:

- **Replace the active one.** When the two standbys cannot reach the active librarian, they vote, and one of them becomes active. When a fetching peer tells a standby that it asked the active one for work and got none, and the standby sees in its copy of the catalogue that no work went out for ten minutes while pages wait, it calls a vote too. So a librarian that is online but stuck is replaced like one that is gone.
- **Bring in a new third.** When one of the three has not answered for an hour, the other two bring in the next peer in the shelf's ranking whose member has none of the three, or the next peer of any member where there is no such peer. The newcomer first takes a copy of the catalogue and then takes its place. Nobody chooses the newcomer. One that was replaced and comes back does not take its place again.

The active librarian can also step back by itself: when keeping catalogues takes it over its bandwidth offer, it hands the role to another and stays on as a standby.

One librarian of three never replaces another or brings one in alone. It cannot tell whether the other two are gone or whether it is the one cut off.

Where a network has fewer than three reliable peers, a shelf has the librarians there are ([decision 72](072-a-network-grows-from-one-peer.md)). One works alone, and brings in the second when there is one. Two need each other, and together bring in the third ([decision 68](068-librarians-agree-by-raft.md)).

The two waits, ten minutes and an hour to start with, are settings in the network record.

What needs no quorum is reading. Any one of the three says which peers hold a site of its shelf, because an old answer does no harm: a holder that is gone does not answer, and the asking peer tries another.

When two are lost within the same hour, the crawls of the shelf's sites pause. The one that is left keeps the catalogue, and the new librarians start from its copy once a list of reliable peers has left the lost ones out (decision 43). When all three are lost within the same hour, the catalogue is lost with them, and the running crawls of the shelf's sites have to be asked for again.
