---
id: 78
title: "The network starts again from its requirements"
status: decided
topics: [project, networking, peers, admin, crawling, storage, queries, removal]
summary: "The first network's design and code are set aside, kept under the git tag network-v1. A new design starts from what the network must do and what we learned about the world, measures peers before anything else, and uses existing algorithms and libraries first. One peer's crawling, storage, parsing, queries, command line and app stay as they are."
---

# 78. The network starts again from its requirements

**What happened.** In its first week the project built most of a network: connections between peers behind home routers, a list of reliable peers agreed from watchers' notes, catalogues kept by librarians on Raft, and handing a catalogue over when its librarians changed. About 45,000 lines of Rust went into it, and no two peers had yet shared a crawl, a capture or a query. Three independent reviews found the same things:

- Most of the work went into deciding who coordinates, before there was any work to coordinate.
- Much of it rebuilt by hand what existing libraries and algorithms already do.
- The hardest parts came from making every peer agree on one list, and from changing a Raft group's members from outside Raft.

**The change.** The design and code of the first network are set aside. Both are kept under the git tag `network-v1`. The network is designed again from two pages:

- [What the network must do](../network/requirements.md): the requirements, without mechanisms.
- [What we learned about the world](../network/facts.md): facts about routers, connections, libraries and tests.

**Who designs it, and from what.** Those two pages are the only starting material from the first network. Nobody, person or agent, reads the tag `network-v1`, the withdrawn decisions or the history of the old network code to design the new one. A review of the new design is given the same two pages and the new documents, not the old design.

**The order.** Peers first find each other and measure each other, and nothing else is built until those measurements are dependable. [Decision 81](081-sharing-work.md) sets out when to choose peers for each kind of work.

[Decision 82](082-iroh-first.md) sets the starting point for implementation and the boundary of our tests.

**What stays.** One peer's crawling, fetching, parsing, storage and queries, the command line, the desktop app, the test server, saved responses and the test world's fake internet and routers. A network's name now only names a local data folder. Decisions that say what the network must do still stand, and the requirements page links them.

**Withdrawn.** These decisions described mechanisms of the first network. Their requirements, where they had any, are on the requirements page:

- 24 Fetch when needed
- 25 Two kinds of peer
- 26 Librarians need a quorum
- 37 A member has a key of their own
- 38 Peers connect directly
- 42 Three copies is the aim, and fewer are allowed
- 43 The reliable peers are the top of a ranking
- 55 An access request carries an optional note
- 61 Watchers measure, and every peer works out the list
- 62 Every role is worked out from the list
- 63 A standby has it first
- 64 Work is posted on boards, and peers come to it
- 66 Every peer announces itself, and every peer holds the announcements
- 67 Sites share a shelf
- 68 A shelf's librarians agree by Raft
- 69 A peer keeps a few neighbours
- 70 Parts are sorted stretches of a site, split past 1 GiB
- 71 How a query learns every part it needs
- 73 Only the list changes a shelf's librarians
- 77 A dial-back comes under a one-off key

Decisions 14 and 39 were already reversed. Decisions 17, 18, 65 and 72 keep only what they say the network must do, not how.
