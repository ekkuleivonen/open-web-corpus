---
id: 65
title: "What is written down as work happens"
status: decided
topics: [crawling, queries, peers]
summary: "What is true for everyone goes in the tables: a capture says how long its answer took. What one peer saw goes in its diary, which only its own member reads. No diary is collected from a network's peers."
---

# 65. What is written down as work happens

To find out why something was slow, we need to know what happened. A company that runs every machine collects all of it in one place. A network of volunteers cannot: nobody owns the machines, and their owners do not want to be watched. So what happened is written in two places, and each has its own readers.

**What is true for everyone goes in the tables,** where any member can ask in SQL. A capture says which peer fetched which page, in which crawl, when, and what came back. It also says **how long the answer took**: from sending the request to the end of the answer, or to where the fetcher stopped reading it.

**What one peer saw goes in its diary.** A peer writes one line for each thing that happened to it and each thing that took time. Each line has the time, what happened, how long it took, and the ids it concerns, such as the crawl.

- The peer rotates between two size-limited diary files. When the current file fills, it replaces the older one.
- Only the peer's own member reads it. It never leaves the machine by itself.
- No query is written in it, so a query is still seen only by the peers that answer it.

**In the test world, all the diaries are collected.** Every peer there is ours, so the diaries can be joined to follow one piece of work across every peer it touched.

**No diary is collected from a network's peers.** What a network wants to know about itself as a whole is counts, never diaries.
