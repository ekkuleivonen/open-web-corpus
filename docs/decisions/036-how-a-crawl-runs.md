---
id: 36
title: "How a crawl runs on one peer"
status: decided
topics: [crawling]
summary: "Links are whatever a browser navigates to, error pages included, and from S2 those in sitemaps and feeds. A crawl carries on after a stop by reading its captures back from the store. At most 1,000,000 pages per crawl."
---

# 36. How a crawl runs on one peer

**Where it starts.** A pattern may begin with `http://` or `https://`; without one, the crawl starts with `https://`. Matching a pattern ignores the scheme and the port, and fetching keeps them. Sites often link to both `http` and `https` forms of their pages, so within a crawl a link is not followed when either form of its address has already been seen. A redirect or `Refresh`, in the header or in a `<meta>` element, to the other form is still followed, since that is how a site moves to `https`; so a page is fetched at most once under each scheme, and each capture keeps the scheme it was fetched with. A pattern's host is compared in its ASCII form, and a pattern with no `*` after its host is put into its normal form like any address; one with a `*` in its path is matched as written apart from percent-encoding, since a `*` may stand for several query settings. If the starting page is not a complete capture and the pattern has a `*`, the host's front page is fetched once to look for links. A starting page that does not match the pattern is fetched only for its links and is not kept; one that matches is kept, complete or with an error.

**What counts as a link.** Whatever a browser navigates to: `<a href>`, `<area href>`, `<iframe src>`, `<frame src>`, HTTP redirects, `<meta http-equiv="refresh">` and the `Refresh` header, read against the page's address or its first `<base href>`. Pages are read the way a browser with scripting on builds them ([decision 47](047-what-dom-holds.md)), so text inside `<script>`, `<style>`, `<textarea>`, `<noscript>` and the like, and what sits in a `<template>`, is not read for links. Pages that answered with an error are read like any other: what a missing page links to is real. Images, scripts, stylesheets, forms and anything JavaScript would build are not followed. The links in sitemaps and feeds are set out in [decision 48](048-what-links-holds.md), and the crawl reads them from S2 on.

**Carrying on after a stop.** A crawl's progress is not stored apart from its captures. A small file per crawl records its pattern, start, limit and whether it finished, and is written before the first fetch. When the program starts and finds an unfinished crawl with the same pattern, start and limit, it reads that crawl's captures back from the store, finds their links again, and carries on. A capture already recorded is never fetched again; a page fetched but not yet recorded when the program stopped may be fetched once more, and the starting page is fetched again if it was not kept.

**The ceiling.** Until a network record sets one, a crawl captures at most 1,000,000 pages, beside the program's other ceilings in [crawling](../architecture/crawling.md). `--limit` sets a lower cap.

**The command.** `owc peer run` runs the peer for the selected network (`--data` and `--network`), and `owc crawl <pattern> [--from <address>] [--limit <n>]` talks to it over its control socket ([decision 51](051-peer-process-and-control.md)), writing one line per HTTP request, with the time it was sent, so the rate limit can be checked against a log. An unfinished crawl carries on when the same crawl is requested again.
