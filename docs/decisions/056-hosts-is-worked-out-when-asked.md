---
id: 56
title: "hosts is worked out when asked"
status: decided
topics: [queries, storage]
summary: "hosts is not kept anywhere: it is worked out from what is placed when a query asks for it, so it shows what is placed like every other corpus table, and its page count is the rows pages has for that host."
---

# 56. `hosts` is worked out when asked

`hosts` is not kept anywhere. A query that reads it works it out from the placed segments, the same ones `pages` and `captures` read. So it shows the same captures as `pages` and `captures`: what is placed, and nothing still in an open file (decision 33). During a long crawl, its counts change a segment at a time, as `pages` and `captures` do. A host's `pages` count is the number of rows `pages` has for that host, so an address whose latest unflagged capture is a redirect is not counted (decision 31), and the count can go down when a page starts to redirect.

**Why.** One rule for every table is easier to understand than an exception for `hosts`. Before, `hosts` changed only when a crawl finished, so during a crawl it disagreed with `pages` and `captures`, and its page count also took in addresses that now redirect. Keeping it up to date instead, by sending every site's counts to every reliable peer each time a segment is placed, would add a chore and traffic that grow with how much the whole network crawls, before anyone has seen a `hosts` query be slow.

**How it adds up.** Every capture of an address sits in one part, so each holder works out its own parts' share of a host's row: its pages and captures, and its earliest and newest capture. The asking peer adds the shares up, with the smallest earliest capture and the largest newest one, as it merges any other count. A query that names a site, a host or an address reads only that site's parts. `links_to` is worked out from `links` the same way, so it counts the links of the segments whose rows are built (decision 57). It counts only the links of the host's current pages, the captures `pages` shows, so links from an older capture of an address are not counted. A link to a host of the same site is not counted either.

**Site and suffix.** A host's `site` and `suffix`, and the site a link goes to, are worked out from the host name with the public list of domain suffixes, by the same rule the fetcher uses to file a capture under its site (decision 8). A host the list does not know ends in a suffix of one label, so `big.test` has the site `big.test` and the suffix `test`. A host that is all suffix, such as `co.uk` or `localhost`, is its own site and its own suffix. A host written as an IP address is its own site, written without brackets, and has no suffix, so `suffix` is empty. A link to a name with nothing but dots in it, such as `http://./`, goes to no site and is not counted. The site is worked out from the host name each time, not taken from the part a capture is filed in, so a host has one row even if a change to the list filed its captures under two sites.

**Named, not built:** a `hosts` query over the whole network reads the capture records of every segment, as any whole-corpus count does. If that shows up as slow, each holder can keep its parts' shares of every host's row beside their segments, worked out again whenever a part's segments change, so it reads those instead. Counts per segment would not do: an address captured in two segments is one page, and a later redirect takes away a page an earlier segment counted. Nothing would be sent anywhere.
