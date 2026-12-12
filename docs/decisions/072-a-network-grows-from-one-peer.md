---
id: 72
title: "A network grows from one peer"
status: decided
topics: [project, peers, networking, crawling]
summary: "A network of one peer is a whole network: that peer holds every role and all the data. As peers join, the same rules spread the roles, the work and the data by themselves, and where there are fewer peers than a rule asks for, a network has what there is. No rule exists only for a small network. A peer that has just joined is handed what it needs by the first peer it reaches."
---

# 72. A network grows from one peer

A network can have one peer ([decision 3](003-one-product-the-network.md)). This says what follows from that for everything else.

**One peer is a whole network.** It is the only reliable peer, the only watcher, the librarian of every shelf and the holder of every part, and it has no neighbours. It starts with one shelf. Everything works: it crawls, stores and answers queries. Nothing in the design is switched off, waiting for more peers.

**The same rules spread things out.** When peers join, the network learns of them and starts to share out what the first peer did alone. No person decides when, and no rule in the program switches to another at some size.

- **Work that needs less trust spreads first.** A peer that joined a minute ago fetches pages: fetching gives it no say over what other peers do. Keeping a catalogue or watching other peers goes to reliable peers: the top of a ranking by time online, in which a new peer starts at the bottom and climbs ([decision 43](043-reliable-peers-ranking.md)).
- **Data spreads as it grows.** A site starts as one part and splits when it is too big ([decision 70](070-part-size-and-splitting.md)). The network starts with one shelf, which splits when it is too heavy ([decision 67](067-sites-share-a-shelf.md)).
- **Where there are fewer peers than a rule asks for, a network has what there is.** A shelf has one librarian, then two, then three ([decision 68](068-librarians-agree-by-raft.md)). A shift has as many watchers as there are reliable peers, up to seven ([decision 61](061-watchers-and-the-list.md)). A part has as many copies as there are peers willing to hold it, up to the network's number ([decision 42](042-copies.md)). An open peer has as many neighbours as there are peers it can keep a connection to, up to its number ([decision 69](069-a-peer-keeps-a-few-neighbours.md)).

**What grows with a network starts as one.** How many parts a site has and how many shelves a network has are not set in advance: each starts as one, and a measurement adds the next. The counts that do not grow with a network, such as three librarians for a shelf or seven watchers for a shift, are the most there can be, and a network has as many as it can up to them.

**No rule exists only for a small network.** A mechanism that only a small network uses, to be taken out as it grows, is two designs and two sets of mistakes. A lab where one person runs every machine is a small network like any other, and has no rules of its own. This does not stop a rule from being changed later, by a decision, when a real network shows the need: the weaknesses the design names say what we would do then.

**A peer that has just joined is handed what it needs.** A peer that has its membership pass and connects for the first time, or comes back after a long time, asks the first peer it reaches. That peer hands it what every peer holds, or says where to get it: the admins' ids and the removed list, the announcements, the list of reliable peers and the ranking in force, the watchers' notes and the fixed lists of the last few shifts, and the map of shelves ([decision 66](066-every-peer-announces-itself.md)). It does not work through everything that happened while it was away. A person who has not been approved yet gets none of this: their peer can only send an access request and ask whether it was approved ([decision 52](052-an-admin-approves-every-member.md)).

When something new is designed, this is the test: does it work with one peer, and does the same rule still hold with ten thousand?
