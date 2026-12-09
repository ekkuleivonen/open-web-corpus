---
id: 32
title: "How a fetch is made"
status: decided
topics: [crawling]
summary: "An honest User-Agent with a contact address, gzip only, no credentials, and the first limits: 24 MiB, 10 s to connect, 30 s to answer, 1 request a second per peer per site."
---

# 32. How a fetch is made

**The program says what it is.** Every request sends `User-Agent: OWCBot/<version> (https://github.com/ekkuleivonen/open-web-corpus)`, following the Wikimedia User-Agent Policy, which many sites follow too: a name of its own with "bot" in it, a version, and where to find out more. It never pretends to be a browser.

**Only gzip.** Requests send `Accept-Encoding: gzip`. A body sent in another encoding is not decoded, so it fails the text check.

**No credentials.** An address with a user name or password in it is refused, so none is ever sent.

**The first limits.** Until a network record sets them, the program uses these, per peer:

- At most 24 MiB of document, counted after compression is undone. It is the size at which the parsers' limits still keep the rows of every real document that fits, on the smallest peer we plan for ([decision 45](045-the-whole-text-is-always-there.md)).
- 10 seconds to connect, and 30 seconds for the whole response.
- At most 1 request a second to one site, and one at a time.

They are ceilings, and the rate limits slow down below them when a site shows strain. Peers that share a network address share the last one (decision 40). The network's own limit for a site is separate, so a network of many peers can crawl a site faster, up to that limit. No setting turns any of these off.
