---
topic: queries
summary: "The tables, SQL, how a query is spread across peers, and its limits."
decisions: [13, 19, 26, 27, 31, 37, 45, 49, 53, 56, 57, 65, 66]
---

# Queries

What a member can ask, and how the answer is worked out across the peers that hold the data.

## The tables

The [schema](../schema.md) lists every table and column. In short: *(Decided: any read-only SQL, and these eight corpus tables.)*

| Table | One row per |
|---|---|
| `hosts` | Host name in the corpus |
| `pages` | Address, pointing at its latest unflagged capture |
| `captures` | Fetch, failed ones included |
| `documents` | Kept capture, with its whole text |
| `links` | Link to an `http` or `https` address, found in a page, a sitemap or a feed |
| `dom` | Node of an HTML or XML page |
| `json` | Value in a JSON response, or in a script of a page whose whole text is JSON |
| `csv` | Record in a CSV or TSV response |
| `peers`, `members`, `crawl_requests`, `leases`, `removals`, `removed_captures` | The network's own state |

**What is kept, and what is worked out.** A peer keeps what was observed: the signed capture record and the document. A column that can be worked out from them, such as `host`, `path` or `flags`, is worked out when it is read, so changing a column changes no file. A column kept for speed is a copy that can be thrown away and built again from the records, marked with a version as parser rows are. *(Proposed)*

`documents`, `links`, `dom`, `json` and `csv` are keyed by capture and hold every capture. A query about the present joins them to `pages`, and a query about history joins them to `captures`. That join costs nothing extra over the network: a page's row and all its captures sit in the same part, so each holder does it locally.

A capture that is not the real page, such as a bot blocker's page, a login wall, a paywall or an empty shell, is flagged, and `pages` never points at it. The flagger's flags are worked out by fixed rules each time a capture is read. *(Decided: see decisions 53 and 59.)*

**Helper functions are deferred.** Reading a capture's visible text in one call, CSS selectors, an HTML table as rows, comparing two captures, and search will be useful, and none is in the first version. *(Decided)*

**Coverage and verification are questions, not attachments.** "How much of this host do we have, and how fresh?" is a query on `hosts`, `pages` or `captures`. "Which peer fetched this page, and did another fetch the same?" is a query on `captures`, where each row names its peer. A member who does not ask gets rows and nothing more. *(Decided)*

A query may use half of the memory its peer offers, take 2 minutes, and send 80 MiB of answer, and it can be cancelled. One that reaches a limit stops and says which, and nothing spills to disk *(Decided: see decision 58)*. Queries can read these tables and nothing else: no files, no network, no extensions.

## How a query runs

**The point is to work where the data is.** A query is split so that each peer holding the data does as much of the work as it can and sends back as little as it can: aggregates, summaries, shortlists. Rows can be exported too, in bulk. Only very large exports are refused, because the network is there to compute what you need, not to be copied down. *(Decided)*

**Where the small tables come from.** Nothing large is kept on every peer just in case. `hosts` is not kept anywhere: it is worked out from what the holders hold when a query asks for it, each holder counting its own parts and the asking peer adding them up, `links_to` included. So `hosts` shows the same captures as every other corpus table, and changes as captures arrive while a crawl runs (decision 56). A running crawl's progress is in `crawl_requests` and its leases are in `leases`, both answered by that site's librarians from the catalogue (decision 65). A peer answers `peers` from what it holds itself: every peer's announcement, and the ranking it works out from the watchers' notes (decision 66). Any reliable peer also answers `members`, `removals` and `removed_captures`. The site a query needs is worked out from its `site`, `host` or `url` conditions.

**What the holders do.** *(Decided: where the result stays exact.)*

- Filter, compute per row, and match text.
- Count, sum, find the smallest and largest, and group, sending one row per group instead of the rows behind it.
- Keep only their own top rows when the query asks for the top N, and sort what they send, so your peer only merges sorted piles.
- Work on a page's whole history, such as its latest version or what changed since the crawl before, because a page's captures all sit in one part.
- Send results packed column by column and compressed.

**Who sees a query.** A query is signed with the member key, and goes straight to the librarians and the holders it needs. Each of them sees the part it answers, the member id, and the network address of the peer that asked. Queries are in no table, so nobody else sees them. *(Decided: see decision 37.)*

**What only your peer can do.** Plan the query, find out which parts hold the data, merge the partial results, finish joins between data held in different places, sort the final answer, and enforce the limits. There is no central server: for any one query, the only meeting points are your own peer and the librarians of the sites it touches, who say which peers hold which parts.

**Finding the holders.** Any one of a site's three librarians answers, active or not, because an old answer does no harm (decision 26): a standby may be a few entries behind, a holder that is gone does not answer, and your peer tries another. Your peer remembers the answer and goes straight to the holders next time, and asks a librarian again only when a remembered holder does not answer. So a query needs a librarian only the first time it touches a site. What must never be out of date is the list of a site's parts: a part your peer does not know of would be left out without a word. How that is ruled out is open. *(Decided: any of the three, and remembering. Open: the list of parts.)*

**When the result would be too big.** A query stops as soon as it is known to need more rows at your peer than its limit allows, and says at least how much it needed, so the query can be narrowed. *(Decided. On one peer, the limit is the 80 MiB of answer of decision 58.)*

**Exact answers only.** Counting distinct values is exact, by merging the values each holder sends. When there are too many distinct values for that, the query reaches its limit and says so. Approximate functions are not offered until a real need appears. *(Decided)*

**Not in the first version.** Holders passing rows to each other, so that matching rows meet somewhere other than your peer. Big distributed databases do this for large joins, but across home connections it is too heavy. It can be added if pulling to your peer turns out too limiting. *(Decided)* Following links many steps across the whole corpus, or ranking every page by its links, is a background job for later, not a query.

**Reliability.**

- If the first holder asked is slow, your peer asks another holder of the same part and takes whichever answers first.
- If no holder of some needed part can be reached, the query fails loudly, with a message naming what it could not reach. It never returns partial rows as if they were complete, and it does not wait. *(Decided)*

**Speed.** Expect seconds to minutes. A query that names sites is the fastest. A query that names no site reaches every holder in the network, is the slowest, and fails if any one part cannot be reached, so on a large network it is expected to be rare. A new capture can be queried as soon as a holder of its part has written it to its open file, within seconds of its fetch (decision 33). In `documents`, `dom`, `links`, `json` and `csv` it also waits for its rows, which are built as it is written (decision 57). While a crawl runs, two holders of a part can answer a moment apart. How many seconds it takes is measured in stage N1b. *(Decided)*

## Weaknesses accepted on purpose

Named, and not built against until they are seen. *(Decided)*

| Weakness | What we would do if it is misused |
|---|---|
| A peer can return a false count for a query. | Send a query to two holders and compare. |
| Nothing limits how much query load a member puts on the others. | Give each member a budget that grows with what their peers have contributed. |
