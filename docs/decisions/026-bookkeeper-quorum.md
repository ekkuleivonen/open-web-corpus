---
id: 26
title: "Bookkeepers need a quorum"
status: decided
topics: [crawling, peers]
summary: "A site has three bookkeepers from different members, and peers that offer more bandwidth keep more books. Two of three are needed to hand out work, to replace a stuck active one, and to bring in a new third."
---

# 26. Bookkeepers need a quorum

A site has three bookkeepers, which belong to three different members: the first three in the site's ranking of reliable peers, passing over a peer whose member already has one. The ranking is weighted by the bandwidth each peer offers, so bigger peers keep more sites' books: bandwidth is what bookkeeping costs. Where fewer than three members have a reliable peer, one member's peers fill the places that are left. One of the three is active, and it hands out work only while it can reach another. If the network splits, the side with one pauses that site.

Two of the three can also act together:

- **Replace the active one.** When the two standbys cannot reach the active bookkeeper, or see in their copy of the books that it has handed out no work for ten minutes while pages wait, the next in line takes over. So a bookkeeper that is online but stuck is replaced like one that is gone.
- **Bring in a new third.** When one of the three has not answered for an hour, the other two bring in the next peer in the site's ranking whose member has none of the three, with a note that both sign, and give it a copy of the books. Nobody chooses the newcomer, and any peer can check the note. If the missing one comes back while it is still on the list of reliable peers, it copies the books and takes its place again.

The active bookkeeper can also step back by itself: when bookkeeping takes it over its bandwidth offer, it hands the role to the next in line and stays on as a standby.

One bookkeeper alone never replaces another or brings one in. It cannot tell whether the other two are gone or whether it is the one cut off.

The two waits, ten minutes and an hour to start with, are settings in the network record.

What needs no quorum is reading. Any one of the three says which peers hold a site, because an old answer does no harm: a holder that is gone does not answer, and the asking peer tries another.

When two are lost within the same hour, the site's crawl pauses. The one that is left keeps the books, and hands them to the new bookkeepers once a list of reliable peers has left the lost ones out (decision 43). When all three are lost within the same hour, the books are lost with them, and the crawl has to be asked for again.
