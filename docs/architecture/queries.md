---
topic: queries
summary: "The tables, SQL, how a query is spread across peers, and its limits."
decisions: [13, 19, 26, 27, 31, 37, 45, 49, 53, 56, 57, 58, 59, 65, 66, 67, 70, 71]
---

# Queries

How a peer answers SQL, and how the planned network divides a query among holders.

## Asking a question

The eight corpus tables work on one peer today. The [schema](../schema.md) defines their columns and gives SQL for coverage, freshness and provenance. Network tables and execution across peers below describe the planned network. **Decided**, **Proposed** and **Open** mark design choices, not availability.

Queries are read-only SQL. They return only the requested rows; coverage, provenance and removals are separate questions, with no attachments to an answer. Zero rows says what the corpus contains, not what exists on the web. *(Decided)*

## Reading the local corpus

The SQL engine uses DataFusion. Each query takes one snapshot of segments, piece folders and open-file lengths. Captures written after that snapshot appear in a later query. Reader guards keep files alive until every table and worker that might read them has finished, so sealing an open file cannot remove a query's input underneath it.

`captures` reads signed capture records. `pages` and `hosts` are SQL views, worked out when asked. Parsed tables stream from rows folders and piece folders, a few sources at a time. `documents` pairs those rows with kept bytes, reading each source once when `text` is requested. `dom` cuts each node's text from the page's text as it reads it. Building rows runs outside the store lock; a newly written capture can therefore appear in `captures` before its parsed rows appear.

**What is kept, and what is worked out.** A peer keeps what was observed: the signed capture record and the document. A column that can be worked out from them, such as `host`, `path` or `flags`, is worked out when it is read, so changing a column changes no file. A column kept for speed is a copy that can be thrown away and built again from the records, marked with a version as parser rows are. *(Proposed)*

`documents`, `links`, `dom`, `json` and `csv` are keyed by capture and hold history for kept documents. A query about the present joins them to `pages`, and a query about history joins them to `captures`. In the planned network, that join costs nothing extra over the network: a page's row and all its captures sit in the same part, so each holder does it locally.

A capture that is not the real page, such as a bot blocker's page, a login wall, a paywall or an empty shell, is flagged, and `pages` never points at it. The flagger's flags are worked out by fixed rules each time a capture is read. *(Decided: see decisions 53 and 59.)*

## Limits and failures

A peer applies three limits to every query it answers ([decision 58](../decisions/058-query-limits.md)). *(Decided)*

| Limit | What it counts | What to try after failure |
|---|---|---|
| Half the memory the peer offers | Query operations such as sorts, joins and grouping; table-reading memory is outside this budget. With no memory offer, half the machine's memory is used. The offer is read for every query. | Filter earlier or reduce the groups or join inputs. |
| 2 minutes | From arrival of the query through its last row | Narrow the query. |
| 80 MiB | The encoded rows sent to the asker, across all answer frames | Select fewer columns, aggregate or export a narrower selection. |

A query stops and reports the limit it reached. It never spills to disk. Cancellation stops it too. Rows stream to the caller, so earlier rows may already have arrived when a later limit or read error occurs; an error means the answer is incomplete. The 80 MiB budget counts encoded rows, not the size of a CSV or JSON export. Control-frame size is checked separately, including column names and framing: one oversized row can fail that check.

Queries can read the registered tables only, with no access to files, the network or extensions. Nothing is written back. Parser failures are different from query failures: a kept document remains available through `documents`, with `parse_error` explaining missing parsed rows. Resource-related parse failures can differ between holders; see the [schema](../schema.md#documents).

## How a network query runs

This section describes the planned distributed execution. The choices are settled unless marked otherwise.

**The point is to work where the data is.** A query is split so that each peer holding the data does as much of the work as it can and sends back as little as it can: aggregates, summaries, shortlists. Rows can be exported too, in bulk. Only very large exports are refused, because the network is there to compute what you need, not to be copied down. *(Decided)*

**Where the small tables come from.** Nothing large is kept on every peer just in case. `hosts` is not kept anywhere: it is worked out from what the holders hold when a query asks for it, each holder counting its own parts and the asking peer adding them up, `links_to` included. So `hosts` shows the same captures as every other corpus table, and changes as captures arrive while a crawl runs (decision 56). A running crawl's progress is in `crawl_requests` and its leases are in `leases`, both answered by that site's librarians from the catalogue (decision 65). A peer answers `peers` from what it holds itself: every peer's announcement, and the ranking it holds, which it works out each shift from the ranking before and the watchers' notes (decision 66). Any reliable peer also answers `members`, `removals` and `removed_captures`. The site a query needs is worked out from its `site`, `host` or `url` conditions.

**What the holders do.** *(Decided: where the result stays exact.)*

- Filter, compute per row, and match text.
- Count, sum, find the smallest and largest, and group, sending one row per group instead of the rows behind it.
- Keep only their own top rows when the query asks for the top N, and sort what they send, so your peer only merges sorted piles.
- Work on a page's whole history, such as its latest version or what changed since the crawl before, because a page's captures all sit in one part.
- Send results packed column by column and compressed.

**Who sees a query.** A query is signed with the member key, and goes straight to the librarians and the holders it needs. Each of them sees the part it answers, the member id, and the network address of the peer that asked. Queries are in no table, so nobody else sees them. *(Decided: see decision 37.)*

**What only your peer can do.** Plan the query, find out which parts hold the data, merge the partial results, finish joins between data held in different places, sort the final answer, and enforce the limits. There is no central server: for any one query, the only meeting points are your own peer and the librarians of the shelves it touches, who say which peers hold which parts.

**Finding the holders.** When a peer needs a site's parts and holders, it asks the active librarian of that site's shelf first, and falls back to the standbys if it does not answer: reading needs no quorum (decision 26). Your peer checks that the returned parts form an unbroken chain from start to end with no gap and no overlap, remembers the answer (never remembering "site not found"), and on later queries goes straight to the holders whose stretch overlaps the query's `site`, `host` or address prefix within one host.

Every query to a holder names the exact stretch it expects, and a holder answers only for stretches it holds in the committed catalogue, refusing any other stretch as not held. A holder that was away answers no query until it has checked its parts against the shelf's catalogue. On a refusal, or when no remembered holder answers, your peer refreshes the site's parts from the shelf's librarians, checks the new chain for gaps, and queries the new parts; a refreshed list that still names a just-refused stretch does not count, so your peer tries another librarian and fails loudly if none is newer.

A whole-corpus query on the corpus tables that names no site checks that the peer's local map of shelves has no gap, asks one librarian of each shelf (refreshing the map of shelves if a librarian refuses the expected shelf stretch as not held), checks every site's parts for gaps, and queries a holder for each part. A query that names no site and reads only catalogue tables (`crawl_requests` or `leases`) asks one librarian for each shelf and contacts no holder of the corpus. *(Decided: see decision 71.)*

A standby can be behind just after a site's first crawl, so a brand-new site may be absent from its answer until it catches up. This is an accepted tradeoff of reading without a quorum; bounding standby staleness belongs with the catalogue's Raft rules ([decision 71](../decisions/071-finding-every-part.md)).

**When the result would be too big.** A query stops as soon as it is known to need more rows at your peer than its limit allows, and says at least how much it needed, so the query can be narrowed. *(Decided. On one peer, the limit is the 80 MiB of answer of decision 58.)*

**Exact answers only.** Counting distinct values is exact, by merging the values each holder sends. When there are too many distinct values for that, the query reaches its limit and says so. Approximate functions are not offered until a real need appears. *(Decided)*

**Not in the first version.** Holders passing rows to each other, so that matching rows meet somewhere other than your peer. Big distributed databases do this for large joins, but across home connections it is too heavy. It can be added if pulling to your peer turns out too limiting. *(Decided)* Following links many steps across the whole corpus, or ranking every page by its links, is a background job for later, not a query.

**Reliability.**

- If the first holder asked is slow, your peer asks another holder of the same part and takes whichever answers first.
- If no librarian of a needed shelf or no holder of some needed part can be reached, the query fails loudly, with a message naming what it could not reach. It never returns partial rows as if they were complete, rather than waiting indefinitely. *(Decided: see decision 71.)*

**Speed.** Expect seconds to minutes. A query that names sites is the fastest. A query on the corpus tables that names no site reads every part in the corpus, is the slowest, and fails if any one part cannot be reached, so on a large network it is expected to be rare. A query that names no site and reads `crawl_requests` or `leases` asks one librarian for each shelf and no holder of the corpus. A new capture can be queried as soon as a holder of its part has written it to its open file, within seconds of its fetch (decision 33). In `documents`, `dom`, `links`, `json` and `csv` it also waits for its rows, which are built as it is written (decision 57). While a crawl runs, two holders of a part can answer a moment apart. How many seconds it takes is measured in stage N1b. *(Decided)*

## Deferred work and accepted weaknesses

Helper functions for visible text, CSS selectors, HTML tables, capture comparisons and search are deferred; see the [schema](../schema.md#not-in-the-first-version). *(Decided)*

These weaknesses are named, with remedies deferred until they are seen. *(Decided)*

| Weakness | What we would do if it is misused |
|---|---|
| A peer can return a false count for a query. | Send a query to two holders and compare. |
| Nothing limits how much query load a member puts on the others. | Give each member a budget that grows with what their peers have contributed. |
