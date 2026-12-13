---
id: 81
title: "Choose peers when there is work to share"
status: decided
topics: [project, networking, peers, admin, storage, crawling, queries]
summary: "Measure peers before assigning work. Choose holders first, then decide how to share crawls and queries. Work on one peer can continue independently."
---

# 81. Choose peers when there is work to share

**Measure first.** A network starts with a [network record](../glossary.md#network-record) for membership and settings. Each peer has a [peer factsheet](../glossary.md#peer-factsheet) with evidence that others can use later. Two laptops might be online for twelve hours a day, one at night and the other in short spells. A single percentage hides the difference. Test that peers can tell them apart before using those measurements to assign work.

**Start with storage.** One peer can already collect captures. Using those captures, test how the network chooses holders, keeps copies and recovers from loss. None of this needs a shared crawl. Check that the network can account for each capture exactly once and identify anything it cannot read. Otherwise a query could silently miss data or count copies twice.

**Then share crawls, then queries.** More peers should improve crawl throughput where capacity allows, within both site rate limits. Queries need to give the same answers as on one peer. Both depend on shared storage. A distributed query can be tested on captures collected by one peer, independently of how crawls are shared.

Design the rules for choosing peers when each task needs them, rather than building a general ranking in advance. Extend the factsheet when a task needs more evidence. Start with what [Iroh](082-iroh-first.md) and the existing peer already do. Record what is missing before adding anything. A catalogue of alternatives is not a prerequisite. The [network requirements](../network/requirements.md) apply throughout.

Work on one peer, the command line and the desktop app can continue independently of the network stages.
