---
id: 72
title: "A network grows from one peer"
status: decided
topics: [project, peers]
summary: "A network of one peer is a whole network: that peer holds every role and all the data. As peers join, the same rules spread the roles, the work and the data by themselves. Nothing is built for a small network that a large one replaces, and no number is guessed in advance."
---

# 72. A network grows from one peer

A network can have one peer ([decision 3](003-one-product-the-network.md)). This says what follows from that for everything else.

**One peer is a whole network.** It is the only reliable peer, the only watcher, the librarian of the only shelf, the holder of every part, and its own only neighbour-to-be. Everything works: it crawls, stores and answers queries. Nothing in the design is switched off, waiting for more peers.

**The same rules spread things out.** When peers join, the network learns of them and starts to share out what the first peer did alone. No person decides when, and no rule is swapped for another at some size.

- **Work that needs less trust spreads first.** A peer that joined a minute ago fetches pages, because a fetch is checked by what comes back. Keeping a catalogue or watching other peers goes to peers that have been measured for a while ([decision 43](043-reliable-peers-ranking.md)).
- **Data spreads as it grows.** A site starts as one part and splits when it is too big ([decision 70](070-part-size-and-splitting.md)). The network starts with one shelf, which splits when it is too heavy ([decision 67](067-sites-share-a-shelf.md)). A part gets as many copies as there are peers willing to hold it ([decision 42](042-copies.md)).
- **Where there are fewer peers than a rule asks for, a network has what there is.** A shelf has one librarian, then two, then three ([decision 68](068-librarians-agree-by-raft.md)). A shift has as many watchers as there are reliable peers, up to seven ([decision 61](061-watchers-and-the-list.md)). A peer has as many neighbours as there are peers it can reach, up to eight ([decision 69](069-a-peer-keeps-a-few-neighbours.md)).

**No number is guessed in advance.** Where the design needs to know how many of something a network should have, it starts with one and lets a measurement add the next. A fixed count would be wrong for most networks, and would have to be changed by hand.

**Nothing is built for small that large replaces.** A mechanism that only a small network uses, to be taken out later, is two designs and two sets of mistakes. A lab where one person runs every machine is a small network like any other, and has no rules of its own.

**A newcomer's first call brings what it needs.** A peer that joins, or comes back after a long time, asks the peer it reaches first. That peer hands it what a peer needs in order to take part, such as the list of reliable peers in force, or says where to get it. The newcomer does not work through everything that happened while it was away.

When something new is designed, this is the test: does it work with one peer, and does the same rule still hold with ten thousand?
