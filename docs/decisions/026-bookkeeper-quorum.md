---
id: 26
title: "Bookkeepers need a quorum"
status: decided
topics: [crawling, peers]
summary: "A site has three bookkeepers from different members. Two of three are needed to hand out work, to replace a stuck active one, and to bring in a new third."
---

# 26. Bookkeepers need a quorum

A site has three bookkeepers, which belong to three different members. One is active, and it hands out work only while it can reach another. If the network splits, the side with one pauses that site.

Two of the three can also act together:

- **Replace the active one.** When the two standbys cannot reach the active bookkeeper, or see in their copy of the books that it has handed out no work for some minutes while pages wait, the next in line takes over. So a bookkeeper that is online but stuck is replaced like one that is gone.
- **Bring in a new third.** When one of the three has not answered for an hour, the other two bring in the next peer in the site's ranking of reliable peers, with a note that both sign, and give it a copy of the books. Nobody chooses the newcomer, and any peer can check the note. If the missing one comes back, it copies the books and takes its place again.

One bookkeeper alone never does either. It cannot tell whether the other two are gone or whether it is the one cut off.

What needs no quorum is reading. Any one of the three says which peers hold a site, because an old answer does no harm: a holder that is gone does not answer, and the asking peer tries another.

When two or three are lost within the same hour, the site's crawl pauses until the next list of reliable peers leaves them out and new ones are worked out (decision 43).
