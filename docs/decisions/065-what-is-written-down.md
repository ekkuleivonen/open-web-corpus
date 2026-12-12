---
id: 65
title: "What is written down as work happens"
status: decided
topics: [crawling, queries, peers]
summary: "Every message about crawl work names the work it is about. What is true for everyone goes in the tables: a capture says how long its answer took, and leases are a table. What one peer saw goes in its diary, which only its own member reads. No diary is collected from a network's peers."
---

# 65. What is written down as work happens

To find out why something was slow, or to tune how work is handed out, we need to know what happened, on more than one peer. A company that runs every machine collects all of it in one place. A network of volunteers cannot: nobody owns the machines, and their owners do not want to be watched. So what happened is written in two places, and each has its own readers.

**Every message names its work.** A message about crawl work carries the ids of the work it is about: its crawl request, its crawl once it has one, and its lease once it has one. So what two peers wrote about the same piece of work can be put side by side. This is there from the start, because it cannot be added afterwards.

**What is true for everyone goes in the tables,** where any member can ask in SQL.

- A capture already says which peer fetched which page, in which crawl, when, and what came back. It also says **how long the answer took**: from sending the request to the end of the answer, or to where the fetcher stopped reading it.
- **`leases` is a table,** with one row for each lease: the crawl, the site, the peer, when it was handed out, when and how it ended, and what came back. It is answered by the site's librarians from the catalogue, like `crawl_requests`. A lease's row is kept for 30 days after its crawl ends.
- `crawl_requests` says when a crawl finished.

So a member who sees something odd can put one query in an issue, and whoever reads it sees what happened. Most of this was public already: a capture names its peer and its crawl. One thing is new: a lease that ran out shows that a peer took work for a site and did not bring it back.

**What one peer saw goes in its diary.** A peer writes one line for each thing that happened to it and each thing that took time: watching a board, asking for a lease, trying to connect to another peer. Each line has the time, what happened, how long it took, and the ids it concerns.

- The peer rotates between two size-limited [diary files](../architecture/peers.md#diary-files-and-lines). When the current file fills, it replaces the older one.
- Only the peer's own member reads it. It never leaves the machine by itself.
- No query is written in it, so a query is still seen only by the peers that answer it.

**In the test world, all the diaries are collected.** Every peer there is ours. Joined by crawl and lease, the diaries give the whole course of one crawl request across every peer it touched. That is where tuning is done.

**No diary is collected from a network's peers.** What a network wants to know about itself as a whole is counts and never diaries. The first of those are the four numbers about its connections (see [networking](../architecture/networking.md)), and how peers report them is not designed yet.

Not settled: whether holders count how often a part is read. It would show which data is asked for most, and it touches what a query reveals, so it waits for the stage that sends queries across the network.
