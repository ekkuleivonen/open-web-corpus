---
id: 65
title: "What is written down as work happens"
status: decided
topics: [crawling, queries, peers]
summary: "Every message about crawl work names its crawl and its lease. What is true for everyone goes in the tables: a capture says how long its answer took, and leases are a table. What one peer saw goes in its diary, which only its own member reads. Nothing is collected from a network's peers."
---

# 65. What is written down as work happens

To find out why something was slow, or to tune how work is handed out, we need to know what happened, on more than one peer. A company that runs every machine collects all of it in one place. A network of volunteers cannot: nobody owns the machines, and their owners do not want to be watched. So what happened is written in two places, and each has its own readers.

**Every message names its work.** A message about crawl work carries the id of its crawl and of its lease. So what two peers wrote about the same piece of work can be put side by side. This is there from the start, because it cannot be added afterwards.

**What is true for everyone goes in the tables,** where any member can ask in SQL.

- A capture already says which peer fetched which page, in which crawl, when, and what came back. It also says **how long the answer took**.
- **`leases` is a table,** with one row for each lease: the crawl, the site, the peer, when it was handed out, when and how it ended, and what came back. It is answered by the site's librarians from the catalogue, like `crawl_requests`. A lease's row is kept for 30 days after its crawl ends.
- `crawl_requests` says when a crawl finished.

So a member who sees something odd can put one query in an issue, and whoever reads it sees what happened. The tables show nothing about a member that was not public already: a capture names its peer and its crawl.

**What one peer saw goes in its diary.** A peer writes one line for each thing that happened to it and each thing that took time: watching a board, asking for a lease, trying to connect to another peer. Each line has the time, what happened, how long it took, and the ids it concerns.

- The diary is a file of a fixed size in the peer's data folder. When it is full, the oldest lines go.
- Only the peer's own member reads it. It never leaves the machine by itself.
- No query is written in it, so a query is still seen only by the peers that answer it.

**In the test world, all the diaries are collected.** Every peer there is ours. Joined by crawl and lease, the diaries give the whole course of one crawl request across every peer it touched. That is where tuning is done.

**Nothing is collected from a network's peers.** If a network later wants to know how it is doing as a whole, peers would report counts and never diaries, and that needs a decision of its own.

Not settled: whether holders count how often a part is read. It would show which data is asked for most, and it touches what a query reveals, so it waits for the stage that sends queries across the network.
