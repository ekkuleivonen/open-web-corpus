---
id: 56
title: "hosts follows placed segments"
status: decided
topics: [queries, storage]
summary: "hosts is brought up to date each time a segment is placed, rewritten or deleted, not when a crawl finishes, so it shows what is placed like every other corpus table. Each part's share is added up by the site's bookkeepers."
---

# 56. `hosts` follows placed segments

`hosts` is brought up to date each time a segment is placed with its holders. So it shows the same captures as every other corpus table: what is placed, and nothing still in an open file (decision 33). During a long crawl, its counts change a segment at a time, as `pages` and `captures` do. A host's `pages` count is the number of rows `pages` has for that host, so an address whose latest complete capture is a redirect is not counted (decision 31), and the count can go down when a page starts to redirect.

**Why.** One rule for every table is easier to understand than an exception for `hosts`. Before, `hosts` changed only when a crawl finished, so during a crawl it disagreed with `pages` and `captures`, and its page count also took in addresses that now redirect.

**How it adds up.** Every capture of an address sits in one part, so each part knows each address's latest capture and can work out its own share of a host's row: its pages, captures and bytes, and its earliest and newest capture. A site's bookkeepers keep each part's share beside the list of parts they already keep. The host's row is the sum of its parts' shares, with the smallest earliest capture and the largest newest one. Each time a part's segments change, the peer that changed them sends the part's new share to the bookkeepers, who publish the site summary to the reliable peers again. A part's segments change when a new one is placed, and when a removal rewrites or deletes one. A host with no capture left in any part has no row. `links_to` is still kept with the site's own holders and fetched when a query asks for it.

**On one peer** there is nobody to send to: the peer brings `hosts` up to date itself when it seals, rewrites or deletes a segment.

**Named, not built:** a site summary is published once for every placed segment, so a network with many crawls running sends many small summaries to every reliable peer. If that traffic shows up, publish at most once in some interval.
