---
topic: queries
summary: "The tables, SQL, how a query is spread across peers, and its limits."
decisions: [13, 19, 27, 37, 39]
---

# Queries

What a member can ask, and how the answer is worked out across the peers that hold the data.

## The tables

The [schema](../schema.md) lists every table and column. In short: *(Decided: any read-only SQL, and these eight corpus tables.)*

| Table | One row per |
|---|---|
| `hosts` | Host name in the corpus |
| `pages` | Address, pointing at its latest complete capture |
| `captures` | Fetch, failed ones included |
| `links` | Link found in a page or a sitemap |
| `dom` | Node of an HTML or XML page |
| `json` | Value in a JSON response |
| `csv` | Record in a CSV or TSV response |
| `unparsed` | Kept capture that no parser reads, with its text |
| `peers`, `members`, `crawl_requests`, `flags`, `votes`, `principles`, `removed_captures` | The network's own state |

`links`, `dom`, `json`, `csv` and `unparsed` are keyed by capture and hold every capture. A query about the present joins them to `pages`, and a query about history joins them to `captures`. That join costs nothing extra over the network: a page's row and all its captures sit in the same part, so each holder does it locally.

Deciding by fixed rules that a response is not the real page, such as a "prove you are human" page, so that `is_complete` can say so, is open.

**Helper functions are deferred.** Reading a capture's visible text in one call, CSS selectors, an HTML table as rows, comparing two captures, and search will be useful, and none is in the first version. *(Decided)*

**Coverage and verification are questions, not attachments.** "How much of this host do we have, and how fresh?" is a query on `hosts`, `pages` or `captures`. "Which peer fetched this page, and did another fetch the same?" is a query on `captures`, where each row names its peer. A member who does not ask gets rows and nothing more. *(Decided)*

Queries have memory, time and output limits and can be cancelled. They can read these tables and nothing else: no files, no network, no extensions.

## How a query runs

**The point is to work where the data is.** A query is split so that each peer holding the data does as much of the work as it can and sends back as little as it can: aggregates, summaries, shortlists. Rows can be exported too, in bulk. Only very large exports are refused, because the network is there to compute what you need, not to be copied down. *(Decided)*

**Where the small tables come from.** Nothing is kept on every peer just in case. Any reliable peer answers `hosts` for the whole network from the site summaries, which each site's bookkeepers publish to the reliable peers when a crawl finishes and after a removal. So `hosts` describes finished crawls. A running crawl's progress is in `crawl_requests`, answered by that site's bookkeepers. `links_to` can be large, so it is kept with each site's own holders and fetched when a query asks for it. Any reliable peer also answers `members`, `peers`, `principles`, `flags`, `votes` and `removed_captures`. Votes are computed, never stored. The site a query needs is worked out from its `site`, `host` or `url` conditions.

**What the holders do.** *(Decided: where the result stays exact.)*

- Filter, compute per row, and match text.
- Count, sum, find the smallest and largest, and group, sending one row per group instead of the rows behind it.
- Keep only their own top rows when the query asks for the top N, and sort what they send, so your peer only merges sorted piles.
- Work on a page's whole history, such as its latest version or what changed since the crawl before, because a page's captures all sit in one part.
- For a query that combines two tables, receive a compact list of the keys that can match from your peer first, and send back only rows that match.
- Send results packed column by column and compressed.

**Who sees a query.** A query is signed with the member key. It reaches the bookkeepers and the holders through two other peers, and the answers come back the same way (decision 39). A holder sees the part it answers and the member key, and not the peer or the network address that asked. Every answer then crosses two more peers than it would directly, and two peers that are not open may not be able to connect to each other at all. How the two are chosen for a query, what large answers cost, and what limit keeps it bearable, is open. *(Decided: the path. Open: the rest.)*

**What only your peer can do.** Plan the query, find out which parts hold the data, merge the partial results, finish joins between data held in different places, sort the final answer, and enforce the limits. There is no central server: for any one query, the only meeting points are your own peer and the bookkeepers of the sites it touches, who say which peers hold which parts.

**When the result would be too big.** A query stops as soon as it is known to need more rows at your peer than its limit allows, and says at least how much it needed, so the query can be narrowed. Lists of keys sent to holders for a join count toward the limit. *(Decided)*

**Exact answers only.** Counting distinct values is exact, by merging the values each holder sends. When there are too many distinct values for that, the query reaches its limit and says so. Approximate functions are not offered until a real need appears. *(Decided)*

**Not in the first version.** Holders passing rows to each other, so that matching rows meet somewhere other than your peer. Big distributed databases do this for large joins, but across home connections it is too heavy. It can be added if pulling to your peer turns out too limiting. *(Decided)* Following links many steps across the whole corpus, or ranking every page by its links, is a background job for later, not a query.

**Reliability.**

- If the first holder asked is slow, your peer asks another holder of the same part and takes whichever answers first.
- If no holder of some needed part can be reached, the query fails loudly, with a message naming what it could not reach. It never returns partial rows as if they were complete, and it does not wait. *(Decided)*

**Speed.** Expect seconds to minutes. A query that names sites is the fastest. A query that names no site reaches every holder in the network, is the slowest, and fails if any one part cannot be reached, so on a large network it is expected to be rare. A new capture can be queried once its segment is sealed and placed. How long that takes, and whether it is bearable, is something the first networks will teach us. *(Decided)*

## Weaknesses accepted on purpose

Named, and not built against until they are seen. *(Decided)*

| Weakness | What we would do if it is misused |
|---|---|
| A peer can return a false count for a query. | Send a query to two holders and compare. |
| Nothing limits how much query load a member puts on the others. | Give each member a budget that grows with what their group has contributed. |
