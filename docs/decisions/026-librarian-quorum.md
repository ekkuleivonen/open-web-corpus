---
id: 26
title: "Librarians need a quorum"
status: decided
topics: [crawling, peers]
summary: "A site has three librarians from different members, and peers that offer more bandwidth keep more catalogues. Two of three are needed to hand out work, to replace a stuck active one, and to bring in a new third."
---

# 26. Librarians need a quorum

A site has three librarians, which belong to three different members: the first three in the site's ranking of reliable peers that are open peers, passing over a peer whose member already has one. Every peer that fetches a site has to reach its librarians, and only an open peer can be reached by every other peer whatever router that peer is behind ([decision 38](038-direct-connections.md)). Where that leaves a place empty, the ranking is gone down again: first taking peers that are not open, still from members that have none of the three, and then any reliable peer. The ranking is weighted by the bandwidth each peer offers, so bigger peers keep more sites' catalogues: bandwidth is what keeping a catalogue costs. So where fewer than three members have a reliable peer, one member's peers fill the places that are left. They are worked out from the site's name and the list, like every role ([decision 62](062-every-role-is-worked-out.md)). One of the three is active, and it hands out work only once another has written the change down ([decision 63](063-a-standby-has-it-first.md)). If the network splits, the side with one pauses that site.

Two of the three can also act together:

- **Replace the active one.** When the two standbys cannot reach the active librarian, or see in their copy of the catalogue that it has handed out no work for ten minutes while pages wait, the next in line takes over. So a librarian that is online but stuck is replaced like one that is gone.
- **Bring in a new third.** When one of the three has not answered for an hour, the other two bring in the next peer in the site's ranking whose member has none of the three, or the next peer of any member where there is no such peer, with a note that both sign, and give it a copy of the catalogue. Nobody chooses the newcomer, and any peer can check the note. If the missing one comes back while it is still on the list of reliable peers, it copies the catalogue and takes its place again.

The active librarian can also step back by itself: when keeping catalogues takes it over its bandwidth offer, it hands the role to the next in line and stays on as a standby.

One librarian alone never replaces another or brings one in. It cannot tell whether the other two are gone or whether it is the one cut off.

The two waits, ten minutes and an hour to start with, are settings in the network record.

What needs no quorum is reading. Any one of the three says which peers hold a site, because an old answer does no harm: a holder that is gone does not answer, and the asking peer tries another.

When two are lost within the same hour, the site's crawl pauses. The one that is left keeps the catalogue, and hands it to the new librarians once a list of reliable peers has left the lost ones out (decision 43). When all three are lost within the same hour, the catalogue is lost with them, and the crawl has to be asked for again.
