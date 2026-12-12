---
id: 72
title: "A network grows from one peer"
status: decided
topics: [project, peers, networking, crawling]
summary: "A network of one peer is a whole network. As peers join, the same rules spread the roles, the work and the data by themselves, and where there are fewer peers than a rule asks for, a network has what there is. No rule exists only for a small network."
---

# 72. A network grows from one peer

A network can have one peer ([decision 3](003-one-product-the-network.md)). This says what follows from that for everything else.

**One peer is a whole network.** It holds every role and all the data. Everything works: it crawls, stores and answers queries. Nothing in the design is switched off, waiting for more peers.

**The same rules spread things out.** When peers join, the network learns of them and starts to share out what the first peer did alone. No person decides when, and no rule in the program switches to another at some size. Work that needs less trust can go to a peer that has just joined; work that needs a peer to stay online goes to peers with the best record of staying online.

**Where there are fewer peers than a rule asks for, a network has what there is.** A count a rule asks for, such as the number of copies of a capture, is the most there can be, and a network has as many as it can up to it.

**No rule exists only for a small network.** A mechanism that only a small network uses, to be taken out as it grows, is two designs and two sets of mistakes. A lab where one person runs every machine is a small network like any other, and has no rules of its own. This does not stop a rule from being changed later, by a decision, when a real network shows the need: the weaknesses the design names say what we would do then.

When something new is designed, this is the test: does it work with one peer, and does the same rule still hold with ten thousand?
