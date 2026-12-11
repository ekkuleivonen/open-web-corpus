---
id: 71
title: "How a query learns every part it needs"
status: decided
topics: [queries, storage]
summary: "Every list of parts or shelves must form an unbroken chain with no gap. Peers remember a site's parts (never remembering missing sites), and holders answer only for parts listed in the committed catalogue, refusing any other stretch so stale lists are refreshed. Whole-corpus queries walk every shelf in the local map of shelves. Any unreachable shelf or part fails the query loudly."
---

# 71. How a query learns every part it needs

A query never returns partial rows as if they were complete: if any data it needs cannot be reached, it fails loudly and names what was missing. To do that, the asking peer must know the full list of parts to read, even when it remembers earlier answers and a part splits behind its back, or when a query names no site at all.

**One gap check for parts and shelves.** Both a site's parts ([decision 70](070-part-size-and-splitting.md)) and the network's shelves ([decision 67](067-sites-share-a-shelf.md)) are contiguous stretches of a sorted row, each running from a lower bound `low`, which is included, up to an upper bound `high`, which is not, written `[low, high)`. Any peer checks a list of stretches for itself: the first must have no lower bound, each stretch's upper bound must equal the next stretch's lower bound, and the last must have no upper bound. A list with a gap or an overlap is refused.

**Remembered parts, refreshed when a holder refuses a stretch.** A peer remembers a site's parts and holders so repeat queries go straight to the holders. It never remembers "site not found": when a site is not among its remembered answers, it asks a librarian of that site's shelf.

Because parts are sorted stretches of reversed host labels, path, query, scheme and port, a query that constrains `site`, `host` or an address prefix within one host reads only the parts whose stretch overlaps those conditions.

Every query sent to a holder names the exact stretch `[low, high)` the asking peer expects. A holder answers only for parts it holds as listed in the committed catalogue, switching from `[low, high)` to `[low, M)` and `[M, high)` only once it learns the swap committed. Any other stretch is refused as not held. A holder that was away answers no query for a part until it has checked its parts against the shelf's catalogue, which it already does to catch up under [decision 42](042-copies.md), so a returning holder cannot serve rows from a long-gone part.

When a holder refuses a stretch as not held, or when no remembered holder of a part answers, the asking peer refreshes that site's part list from the shelf's librarians, checks that the new list forms an unbroken chain with no gap, updates its remembered list and queries the new parts. If a refreshed list still names the exact stretch a holder just refused, that librarian is behind and does not count: the asking peer tries another librarian of the shelf, and if none has a newer list, fails loudly.

**Which librarian to ask.** When a peer needs a fresh list from a shelf's librarians, it asks the shelf's active librarian first and falls back to the standbys if it does not answer. Reading needs no quorum ([decision 26](026-librarian-quorum.md)): any one of the three answers from its copy of the catalogue, so a shelf stays readable even while two of its librarians are away.

Accepted trade-off: if the active librarian is unreachable and a query falls back to a standby that is behind right after a site's first crawl, that brand-new site may not appear until the standby catches up. Bounding how far behind a standby may answer reads belongs with the catalogue's Raft rules ([decision 68](068-librarians-agree-by-raft.md)).

**Whole-corpus queries.** A query on the corpus tables that names no site, such as `SELECT * FROM hosts` or `SELECT count(*) FROM pages`, starts from the peer's local map of shelves and checks that the shelves form an unbroken chain from start to end with no gap.

It asks one librarian of each shelf (active first, falling back to standbys) for every site and part in that shelf's catalogue. Each call names the exact shelf stretch expected; if a shelf has split, the librarian refuses the old stretch as not held and points to where the sites went so the asking peer refreshes its map of shelves and checks it again for gaps. For every site returned, the asking peer checks that its parts form an unbroken chain with no gap, and queries a holder for each part.

A query that names no site and reads only catalogue tables, such as a member's own `crawl_requests` or `leases`, asks one librarian for each shelf the same way and contacts no holder of the corpus.

**Failing loudly.** If a holder of a needed part is slow or does not answer, the asking peer tries another holder of the same part. If no librarian of a needed shelf can be reached, or no holder of a needed part can be reached, the query stops and fails loudly, naming the shelf, site or part it could not reach.

**Query limits.** The default limits at the asking peer, half of its offered memory, 2 minutes, and 80 MiB of answer, with no spilling to disk, are already settled in [decision 58](058-query-limits.md).
