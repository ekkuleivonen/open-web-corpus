---
topic: crawling
summary: "Crawl requests, patterns, how a crawl runs on one peer, the peer's rate limits, and the rules every fetch keeps."
decisions: [2, 8, 9, 10, 29, 30, 32, 35, 36, 40, 48, 53, 56, 59, 60, 81]
---

# Crawling

How a crawl request becomes captures on one peer: what can be asked for, how the crawl follows links, and how fast a site is fetched. [Sharing a crawl](#sharing-a-crawl) is planned.

This chapter describes the design. **Decided**, **Proposed** and **Open** mark how settled a choice is.

## Requests and crawls

### The site is the unit

A [site](../glossary.md#site) is normally a registered domain, such as `example.com` or `wikipedia.org`, worked out with the public list of domain suffixes, using its registry entries such as `com` and `co.uk` and not the ones added by hosting companies. Every host name under it, such as `shop.example.com` or `en.wikipedia.org`, belongs to that site and appears in `hosts`. Crawl requests, crawls, rate limits and storage are all organised by site. *(Decided: one concept. Proposed: the details.)*

One consequence: a crawl request for a domain that hosts many people's sites, such as `wordpress.com`, covers every site hosted there, under one rate limit.

### Patterns

A member asks for a crawl of an address pattern with `owc crawl`. A pattern is always written the same way, and `*` matches anything, including slashes. *(Decided: always a pattern, with an optional page cap. Proposed: the details.)*

- `*.example.com/*`: every page on every host of the site, including `example.com` itself.
- `example.com/*`: every page on that one host.
- `en.wikipedia.org/wiki/*`: one path on one host.
- `en.wikipedia.org/wiki/*/world`: a wildcard in the middle.
- `example.com/foo/bar/12`: a pattern with no `*` matches only itself, so it selects a single address.

The site is worked out from the pattern. A pattern that starts with `*.` is allowed only when the name that follows is neither all suffix (such as `co.uk`, `com` or `localhost`) nor an IP address; bare `co.uk/*` without `*.` still maps to the site `co.uk` ([decision 56](../decisions/056-hosts-is-worked-out-when-asked.md)). `--from` names a page to start from. `--limit` caps how many pages a crawl captures, below the program's ceiling. A file of patterns, one per line, each with its own limit if needed, can be given at once, up to 10,000 lines. Single addresses are just patterns without a `*`, so there is only one kind of crawl request. Crawl requests are the only way anything enters the corpus. *(Decided)*

### Starting and following links

Each crawl request is served by one crawl. Where it starts: *(Decided)*

- A pattern that begins with `*.`, such as `*.example.com/*`, starts at the front page of the name that follows.
- Any other pattern starts at its fixed part, before the first `*`.
- If that address gives nothing, the host's front page is fetched once, to look for matching links.
- `--from` names a starting page instead.
- A starting page that does not match the pattern is fetched only to find links. It is not kept.

The crawl follows matching links, including those in error pages, sitemaps and feeds. It ignores ordinary links to an address already seen under either HTTP or HTTPS. Redirects and refreshes can switch schemes, so an address can be captured once under each scheme. Unlinked pages and hosts can be missed.

A crawl ends at its limit or when it runs out of links. Revisit by making another request. See [decision 36](../decisions/036-how-a-crawl-runs.md) for the details and [decision 48](../decisions/048-what-links-holds.md) for link types. *(Decided)*

### Carrying on after a stop

A crawl's progress is not stored apart from its captures. A small file per crawl records its pattern, start, limit and whether it finished, and is written before the first fetch. When the peer starts and finds an unfinished crawl, or the same crawl is asked for again, it reads that crawl's captures back from the store, finds their links again, and carries on. A capture already recorded is never fetched again; a page fetched but not yet recorded when the peer stopped may be fetched once more. *(Decided: see [decision 36](../decisions/036-how-a-crawl-runs.md).)*

### Normal form

The same page can be written many ways: `https://EXAMPLE.com:443/shoes?utm_source=mail#reviews` and `https://example.com/shoes` are one page. So every address is put into its **normal form** before the crawl checks whether it has seen it, and the crawl fetches the normal form, once. Patterns are matched against it too. *(Decided)*

[Decision 30](../decisions/030-normal-form.md) gives the rules for schemes, hosts, ports, fragments, paths, percent-encoding and query settings, including which tracking settings and session ids are removed. Case in paths and queries, trailing slashes and `www.` are left to the site's redirects.

The address as it was linked is kept beside the normal form, so a wrong rule shows in the data. A site that adds other session ids to every link makes new addresses without end, and the page cap ends that crawl.

## Site rates

Crawls of different sites run in parallel. Each is crawled as fast as its rate limit allows. *(Decided)*

A peer never sends more than its rate to one site, and each peer counts as its own visitor, even when it shares a network address with other peers ([decision 10](../decisions/010-two-rate-limits.md), [decision 40](../decisions/040-protecting-the-connection.md)). The [network-wide limit](../network/requirements.md#crawling) is not enforced across separate peers today.

### Ceilings

The program's ceilings are 1 request a second per site, one at a time, at most 24 MiB of document, 10 seconds to connect, 30 seconds for the whole response, and 1,000,000 pages per crawl. No setting turns the limits off. Separate peers on one machine do not know about each other, so their loads add up, and we say so. *(Decided)*

### Slowing down below the ceilings

Below its ceiling, a peer slows down for a site by itself. A "too many requests" answer, a server error, a failed connection or name lookup, or an answer more than three times slower than the site's recent ones doubles the peer's wait before its next request to that site, up to 15 minutes, and a `Retry-After` header is honoured up to the same limit. Each answer after that brings the wait a tenth of the way back to the ceiling. *(Decided)*

When a peer's own address is in trouble, with blocks or "prove you are human" checks from many sites at once, it slows down for every site, before the people who share its connection notice. The rules for telling that are open: they need the fixed rules for a response that is not the real page. *(Decided: the slowdown, see [decision 40](../decisions/040-protecting-the-connection.md). Open: the rules.)*

## Sharing a crawl

**Planned, after [keeping copies](storage.md#keeping-copies).** One signed crawl request names the member, starting address, pattern and limit. Sharing it does not multiply the limit. Count distinct requesting members, not machines, for each [site minimum](../decisions/041-site-minimums.md). A member’s own requests always qualify. Respect offers, public-address checks, removal, the owners’ `robots.txt` policy and both site rate limits on every participating peer.

**Proposed.** First share different sites. To share a large site, give one replaceable peer at a time responsibility for its network-wide pace across all crawls. Let it assign distinct next addresses to willing peers within that pace. Each fetcher still applies its own, possibly slower, pace and connection-wide slowdown. Return discovered links to the peer assigning work. Send the signed captures through the same storage path as a local crawl. Measure distinct pages captured per unit of time, not attempts. More peers cannot help a site already at its network limit.

**Open for crawling:** safe handover. Recover the pages already captured and the remaining page allowance from shared progress and the inventory. A fetch interrupted before recording may need repeating; never count a completed page twice. Two peers taking charge across a split, delayed assignments still in flight or losing the last send time on restart could exceed the site limit. Stop issuing work when the remaining allowance is uncertain. Demonstrate recovery and check the actual requests at the site before claiming both limits hold.

## Fetch rules

### Refused fetches

The program refuses addresses other than public `http` or `https`, checking for private, local and internal network addresses at every redirect. It sends no credentials, including a user name or password written in an address, fills in no login forms and never pays. It refuses responses over the size limit. *(Decided)*

### Request headers

Every request sends `User-Agent: OWCBot/<version> (https://github.com/ekkuleivonen/open-web-corpus)`, in the form the Wikimedia User-Agent Policy asks for, and `Accept-Encoding: gzip`. It never pretends to be a browser. *(Decided)*

### robots.txt

Whether `robots.txt` is honoured is a choice for each network's owners ([decision 2](../decisions/002-scope.md)). The crawler does not check `robots.txt` yet. *(Decided: the choice. Open: when it is built.)*

### Browser rendering

Rendering pages in a browser is planned (stage SX). Every capture names how it was fetched, so they can be told apart. Only the finished page is kept, as text. A rendered page counts as one request against the rate limits, however many files the browser loads for it; the browser loads no images, video or fonts, and the slowdown a peer makes by itself watches every answer the browser gets from the site ([decision 60](../decisions/060-a-rendered-page-counts-once.md)).

### Bot blockers

OWC fetches over plain HTTP, and later in a browser, and nothing more. A page behind a bot blocker or a "prove you are human" check is captured as it came back, and the flagger flags it `blocked`. *(Decided: see [decision 53](../decisions/053-bot-blockers-are-not-got-past.md), [decision 59](../decisions/059-the-flagger.md).)*

## Weaknesses accepted on purpose

Named, and not built against until they are seen. *(Decided)*

| Weakness | What we would do if it is misused |
|---|---|
| Rate limits protect a site, not a server. Many small sites on one shared server each get their own limit. | Limit per server address as well. |
| Peers that share a network address, such as several peers on one machine, each keep one visitor's pace, so a site sees that address send more than one visitor would. The slowdown catches a site that shows strain. | Peers at one address split one allowance between them. |
