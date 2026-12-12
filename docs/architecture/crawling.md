---
topic: crawling
summary: "Crawl requests, patterns, crawls, which sites a peer works on, librarians, leases, rate limits and quorum."
decisions: [2, 4, 7, 8, 9, 10, 26, 29, 30, 32, 35, 36, 37, 40, 41, 42, 43, 48, 53, 56, 59, 60, 61, 62, 63, 64, 65, 66, 67, 68, 70, 72, 73]
---

# Crawling

How a member's crawl request becomes captures: what can be asked for, who hands out the work, and how fast a site is fetched.

This chapter describes the design. **Decided**, **Proposed** and **Open** mark how settled a choice is.

Follow the work through [requests](#requests-and-crawls), [scheduling](#finding-and-scheduling-work), [leases](#fetching-under-a-lease) and [site rates](#site-rates). [Shelves and librarians](#shelves-and-librarians) explain who keeps the catalogue; [quorums](#catalogue-agreement-and-quorums) and [handover](#replacement-and-handover) explain what happens when they change or fail.

## Requests and crawls

### The site is the unit

A site is a registered domain, such as `example.com` or `wikipedia.org`, worked out with the public list of domain suffixes, using its registry entries such as `com` and `co.uk` and not the ones added by hosting companies. Every host name under it, such as `shop.example.com` or `en.wikipedia.org`, belongs to that site and appears in `hosts`. Crawl requests, crawls, librarians, rate limits and storage are all organised by site. *(Decided: one concept. Proposed: the details.)*

One consequence: a crawl request for a domain that hosts many people's sites, such as `wordpress.com`, covers every site hosted there, under one rate limit.

### Patterns and receipts

A member requests an address pattern, and their peer sends a crawl request note, signed with the member key, straight to the three librarians of the site it names. It is not sent to every peer. The member waits only for their receipt, not for the crawl. If fewer than two of the three can be reached, the peer keeps the note and tries again until two have it, or all of them where a site has fewer than three. *(Proposed: the retry.)* A pattern is always written the same way, and `*` matches anything, including slashes. *(Decided: always a pattern, with an optional page cap. Proposed: the details.)*

- `*.example.com/*`: every page on every host of the site, including `example.com` itself.
- `example.com/*`: every page on that one host.
- `en.wikipedia.org/wiki/*`: one path on one host.
- `en.wikipedia.org/wiki/*/world`: a wildcard in the middle.
- `example.com/foo/bar/12`: a pattern with no `*` matches only itself, so it is one page, fetched once.

The site is worked out from the pattern. A pattern that starts with `*.` is allowed only when the name that follows is neither all suffix (such as `co.uk`, `com` or `localhost`) nor an IP address; bare `co.uk/*` without `*.` still maps to the site `co.uk` ([decision 56](../decisions/056-hosts-is-worked-out-when-asked.md), [decision 70](../decisions/070-part-size-and-splitting.md)). `--from` names a page to start from. `--limit` caps how many pages a crawl request captures, and the network record sets a ceiling no crawl request can exceed. A member can also request a file of patterns, one per line, each with its own limit if needed, up to 10,000 lines at a time. Single addresses are just patterns without a `*`, so there is only one kind of crawl request. Crawl requests are the only way anything enters the corpus. Every crawl request is scheduled at once; how soon it comes back depends on how busy the network is. *(Decided)*

### Starting and following links

Each crawl request is served by one crawl. Where it starts: *(Decided)*

- A pattern that begins with `*.`, such as `*.example.com/*`, starts at the front page of the name that follows.
- Any other pattern starts at its fixed part, before the first `*`.
- If that address gives nothing, the host's front page is fetched once, to look for matching links.
- `--from` names a starting page instead.
- A starting page that does not match the pattern is fetched only to find links. It is not kept.

From there the crawl follows only links that match the pattern and captures each page once; a link to the `http` or `https` form of a page already seen is not followed ([decision 36](../decisions/036-how-a-crawl-runs.md)). A link is whatever a browser would navigate to, on any page, error pages included, and a link in a sitemap or a feed. Decisions [36](../decisions/036-how-a-crawl-runs.md) and [48](../decisions/048-what-links-holds.md) list the links; decision 36 also describes carrying on after the program stops. So a pattern limits both what is captured and what is followed: a matching page that is not linked from the start or from another matching page is not found, and neither is a host that nothing links to. The crawl ends when nothing is left to fetch or the limit is reached. Nothing repeats by itself: to crawl a site again, a member requests it again. A crawl request whose scope is already covered by a running crawl joins that crawl, and the crawl records every crawl request it serves. *(Decided: crawl by links, each page once per crawl, no intervals, patterns and limits. Proposed: the rest.)*

### Joining and finishing a crawl

A crawl request joins a running crawl only when their patterns and starting pages are the same and the request’s limit is no higher than the crawl’s. A crawl's limit counts the addresses it has kept on its to-do list, fetched or not, so it takes no new ones once the limit is reached, and ends when the leases still out come back. A request that arrives just as the crawl it would join ends starts a new crawl. A crawl that ends keeps its counts and its crawl requests and drops its addresses, and its leases are dropped 30 days after it ended, counted by the times written in the catalogue's entries. *(Proposed)* Those times come from the clock of whichever librarian was active, so the 30 days are only as good as the librarians' clocks: a librarian whose clock is a month off is a broken peer. *(Proposed)*

### Normal form

The same page can be written many ways: `https://EXAMPLE.com:443/shoes?utm_source=mail#reviews` and `https://example.com/shoes` are one page. So every address is put into its **normal form** before the crawl checks whether it has seen it, and the crawl fetches the normal form, once. Patterns are matched against it too. *(Decided)*

[Decision 30](../decisions/030-normal-form.md) gives the rules for schemes, hosts, ports, fragments, paths, percent-encoding and query settings, including which tracking settings and session ids are removed. Case in paths and queries, trailing slashes and `www.` are left to the site’s redirects.

The address as it was linked is kept beside the normal form, so a wrong rule shows in the data. A site that adds other session ids to every link makes new addresses without end, and the page cap ends that crawl.

## Which sites a peer works on

Any member can ask for a crawl of any site, and it is scheduled at once. No list says which sites may be crawled. What differs is which peers do the work. *(Decided: see [decision 41](../decisions/041-site-minimums.md).)*

- Each peer has a **site minimum**: how many members must have asked for a crawl of a site. The peer fetches and keeps a site only when the site meets it.
- 0 means no minimum, and it is 0 by default, which is every site. The default is in the network record, `owc peer join` proposes it, and `owc peer offer` changes it. A cautious member sets a higher number.
- **A member's own peers always take the member's own crawl requests,** whatever their site minimum: they fetch for them and keep what was fetched. So a member can always bring in a new site.
- **One member counts once,** however many peers they run and however often they ask. A member who wants a site crawled more widely asks for it too.
- A site few peers will work on is crawled more slowly and has fewer copies (see [storage](storage.md)). It gains helpers as more members ask for it.
- Keeping catalogues is not covered. A librarian holds a site's list of addresses, never its pages.
- A peer whose minimum is raised stops taking work for the sites that no longer meet it, and gives up each part it holds of them once another peer has it. *(Proposed)*

The members who asked for a site are in `crawl_requests`. How many sites link to a site is not a minimum: the count would have to be kept in step across the network, for every site ([decision 41](../decisions/041-site-minimums.md)). *(Decided)*

Work goes only to peers whose site minimum the site meets, and to the peers of the members who asked for the site. A peer picks up a site only when it has capacity to spare, and it holds one lease for a site at a time. A peer that fails its share of a site is probably not the right peer for it, and its work goes to another. *(Decided)*

## Finding and scheduling work

Crawls of different sites run in parallel. Each is crawled as fast as its rate limit and the free capacity allow. *(Decided)*

Every member crawls. *(Decided)*

### Boards and postings

A librarian never looks for peers. Every reliable peer keeps a **board**: one **posting** for each site of the shelves it is the active librarian of that has room for more fetching peers, saying the site, how many members asked for it, how many more peers it has room for, how many pages are left, and how long it has waited. A free peer keeps a line open to some reliable peers and is told when their boards change, so a new posting is seen at once by every peer watching, and where free peers are watching, a crawl of a hundred pages has them within about a second. Nothing is sent to every peer. *(Decided: see [decision 64](../decisions/064-work-is-posted-on-boards.md).)*

### Choosing a site and a peer

The peer picks the posting: its own member's crawl requests first, then the site with the fewest pages left, so a small crawl goes ahead of a large one. The librarian chooses among the peers that came and decides how large the lease is. A peer that is working a site gets its next lease from the site's active librarian, whichever peer that is by then, and reads no board for it. *(Decided: see [decision 64](../decisions/064-work-is-posted-on-boards.md). Proposed: a lease is about 20 addresses and lasts a minute and one gap at its pace, a free peer watches up to a few dozen boards picked at random, a librarian takes peers in the order they came, and a peer watches a board by asking and waiting: the reliable peer answers when its board changes, or after half a minute.)*

**Fetching is not a role.** Nobody needs to find a fetching peer, so no list names them. The lease is the short turn a peer takes on a site. *(Decided: see [decision 64](../decisions/064-work-is-posted-on-boards.md).)*

**Built to be tuned.** What a posting says, how a peer picks, and how a librarian chooses are three rules, each kept in one place in the program. A pretend network of many peers measures a change to any of them. *(Decided: see [decision 64](../decisions/064-work-is-posted-on-boards.md).)*

### Building the to-do list

The to-do list begins with the crawl's starting address. The first batch is that one page. The peer that fetches it returns the links it found that match the pattern. The librarian drops the ones already seen, and adds the rest to the list. Batches grow as the list grows.

Peers return found links through the librarian, rather than passing them straight to each other. The librarian needs to see the addresses already found and the whole network’s pace for the site, so it can avoid duplicate work within a crawl and enforce the site’s rate.

## Fetching under a lease

Work is handed out as **leases**: short-lived permissions to fetch a few addresses, at a stated pace. A lease says how long it lasts, and no two peers compare their clocks: the fetching peer counts from the moment it asked, so it always stops before the librarian gives the addresses to another ([decision 68](../decisions/068-librarians-agree-by-raft.md)).

Every peer’s clock, a librarian’s too, may run up to 1% fast or slow against real time. A fetching peer makes its requests in a lease one gap apart at the lease's pace, makes no request less than one gap before the lease's time is over, counted on its own clock from the moment it asked, and returns the lease no sooner than one gap after its last request. So a site never sees two requests closer than a gap in one lease's share of its rate, from one lease to the next as well, and a lease whose addresses fill its whole length is still returned in time.

A librarian holds a lease’s addresses 5% longer than the lease lasts, counted on its own clock from when it handed the lease out, and by the length written in the lease, not its own setting. So the fastest librarian and the slowest peer still never let two peers hold one address at once.

That rule is for one crawl: two crawls of a site whose patterns overlap each lease the addresses they share, since each crawl captures each of its pages once and a crawl asked for again keeps its own captures too ([decision 35](../decisions/035-crawl-and-crawl-request.md)). Both crawls' fetches count against the site's one rate.

Each ask carries a number, and a lease names the ask it answers, so a peer counts from that ask even when the answer comes late or is sent again.

A peer takes a lease only as the answer to the ask it is waiting on now, and drops an answer that names any other ask: once it has taken a lease, that ask is finished and forgotten, so a late or repeated answer never makes it fetch a lease again. An ask with a lower number than one the librarian already holds for that peer is ignored. *(Proposed)*

### Choosing addresses, pace and length

The oldest running crawl of the site goes first. Addresses from a lease that ran out, or that a peer returned unfetched, go back to the front of the to-do list. A lease's pace is the most a peer may send to the site, or the room left under the site's rate if that is less, and a lease takes up to about 20 addresses: its share of those waiting among as many peers as the site has room for under its rate, or among the peers that came if more did, so a small crawl is spread over its peers at once, even when they come one at a time.

Every lease lasts the lease length and one gap at its pace, so a lease at one request a second lasts 61 seconds, and it carries as many addresses as fit in the lease length at its pace, and at least one. The gap on top leaves a whole lease length for the answer to reach the peer and for its first request, however slow the pace.

A peer whose pace is too low for one address in the lease length, because it slowed down for the site, because the site's rate or what is left of it is that low, or because the network's pace for one peer is, gets a lease of one address, and the librarian goes on to the next peer in line, so one slow peer never holds up the others. An ask with no pace is refused.

When the network's rate is lowered, the leases already out keep their pace until they end. A peer asks for a lease on one site, the one it picked from a board. A change of a site's rate is itself an entry, and a lease handed out while a lower rate waits for its quorum already keeps to the lower one. *(Proposed)*

### Returning captures and links

A peer returns the links it found to the librarian: only those that match the crawl's pattern, each one once per lease, and compressed, which leaves a small part of what the pages held *(Proposed)*.

It returns its captures to the part's **sealing peer**: one holder of that part of the site, a reliable peer where one is willing to hold it. The sealing peer accepts captures only under a lease the librarian confirms is current, and seals segments. That confirmation needs the same check as a lease handed out again: a quorum confirms that the librarian is still active and its copy is up to date, so a librarian that was cut off cannot confirm a lease that has ended *(Proposed)*.

It numbers each capture and passes it at once to the part's other holders, which write it to their own open files in that order, and it confirms the capture to the fetching peer only when a second holder has stored it. Until then the fetching peer keeps the capture. Where a part has only one willing holder, the sealing peer confirms once it has stored the capture itself ([decision 42](../decisions/042-copies.md)). Every holder seals the same segments from the same captures, so every copy is identical. A lease is done when both its captures and its links have been accepted.

A lease not returned in time goes to another peer. If the first peer returns late, its captures are dropped. So each page has one capture per crawl, but a site may occasionally see a page fetched twice.

## Site rates

Two rate limits apply to every fetch. *(Decided)*

- **Per peer, per site.** One peer never sends more than this to one site. Each peer counts as its own visitor, even when it shares a network address with other peers ([decision 40](../decisions/040-protecting-the-connection.md)).
- **Per network, per site.** All peers together never send more than this. The active librarian of the site's shelf enforces it, and each lease carries its pace, so the limit governs actual fetches and not only how fast work is handed out. Because a librarian needs a quorum to hand out work, a split network cannot double the load while both sides hold the same list of reliable peers.

### The network rate guarantee

The proposed guarantee rests on three rules:

1. The paces of the leases out on a site never add up to more than its rate.
2. Within a lease, two requests are never closer than the lease’s gap.
3. A lease’s share of the rate goes to another peer only a gap after its last request.

So over any stretch of time a site gets no more than its rate and 1%, and one request for each peer fetching it. That rests on two things no librarian can see: that every peer's clock is within 1% of real time, since a lease's pace is counted on the fetching peer's clock, and that every peer keeps to its lease's pace. A peer that does not is the weakness of a peer that misbehaves, named below.

### Lowering a rate

A lowered rate counts once a quorum holds it. The leases already out keep their pace until they end ([decision 68](../decisions/068-librarians-agree-by-raft.md)), and a lease lasts a minute and one gap at its pace, so a slow lease keeps the old pace for longer than a minute. No lease handed out after the lowered rate counts takes the site over it.

### Checking the guarantee

The pretend network checks each of the three exactly, on real time: the time between the requests of each lease, the time from a lease's last request to the peer returning it and to its end in the catalogue, and the paces out each time a lease is handed out, from the librarians' committed catalogue, counting every lease that is out. So the leases out when a rate is lowered are no finding by themselves, and a lease handed out while they still take the site over the new rate is. *(Proposed)*

So adding peers does speed up one site, until the network's limit for that site is reached. After that, more peers only help other sites.

### Slowing down below the ceilings

The numbers in the network record are ceilings. Below them, the network finds each site's real limits by watching two signals. *(Decided)*

- **A jump in the site's response time**, seen across peers, means the site as a whole is near its limit. The librarians slow the whole network down for that site.
- **"Too many requests" answers to one peer** mean that peer has reached what the site allows a single visitor. That peer slows down, and the others carry on.

Until a network record sets them, the program uses its own ceilings: 1 request a second per peer per site, one at a time, at most 24 MiB of document, 10 seconds to connect, 30 seconds for the whole response, and 1,000,000 pages per crawl. *(Decided)*

Below its ceiling, a peer slows down for a site by itself. A "too many requests" answer, a server error, a failed connection or name lookup, or an answer more than three times slower than the site's recent ones doubles the peer's wait before its next request to that site, up to 15 minutes, and a `Retry-After` header is honoured up to the same limit. Each answer after that brings the wait a tenth of the way back to the ceiling. *(Decided)*

When a peer's own address is in trouble, with blocks or "prove you are human" checks from many sites at once, it slows down for every site, before the people who share its connection notice. The rules for telling that are open: they need the fixed rules for a response that is not the real page. *(Decided: the slowdown, see [decision 40](../decisions/040-protecting-the-connection.md). Open: the rules.)*

No setting turns the limits off. Separate networks do not know about each other, so their loads add up, even from peers on one machine, and we say so.

## Fetch rules and network policy

### Refused fetches

The program refuses addresses other than public `http` or `https`, checking for private, local and internal network addresses at every redirect. It sends no credentials, including a user name or password written in an address, fills in no login forms and never pays. It refuses responses over the size limit and pages and hosts on the network’s blacklist (see [removal](removal.md)).

### Request headers

Every request sends `User-Agent: OWCBot/<version> (https://github.com/ekkuleivonen/open-web-corpus)`, in the form the Wikimedia User-Agent Policy asks for, and `Accept-Encoding: gzip`. It never pretends to be a browser. *(Decided)*

### Network policy

The owners choose whether the network honours `robots.txt`. The setting applies to every peer in that network. *(Decided: see [decision 2](../decisions/002-scope.md), [decision 4](../decisions/004-in-or-out.md).)*

### Browser rendering

Rendering pages in a browser becomes a capability in the network record (stage SX). When a network turns it on, it is on for the whole network. A peer says whether it has a browser it can use, as it says how much memory it has, and work that needs one goes to the peers that have one ([decision 40](../decisions/040-protecting-the-connection.md)). Every capture names how it was fetched, so they can be told apart. Only the finished page is kept, as text. A rendered page counts as one request against the rate limits, however many files the browser loads for it; the browser loads no images, video or fonts, and the slowdown a peer makes by itself watches every answer the browser gets from the site ([decision 60](../decisions/060-a-rendered-page-counts-once.md)).

### Bot blockers

OWC fetches over plain HTTP, and later in a browser, and nothing more. A page behind a bot blocker or a "prove you are human" check is captured as it came back, and the flagger flags it `blocked`. *(Decided: see [decision 53](../decisions/053-bot-blockers-are-not-got-past.md), [decision 59](../decisions/059-the-flagger.md).)*

### Crawl request budgets

Any member may request as much as the network can carry. If someone abuses that, the remedy is a budget that grows with what a member's peers have contributed (see the weaknesses below). Every crawl request names the member who asked, every capture names the peer that fetched it, and every peer names its member, so both numbers are there to compare. *(Decided: no budget for now.)*

## Shelves and librarians

### Dividing sites into shelves

All sites sit in one row, sorted by site name with its labels turned around (`com.example`, `org.wikipedia`, `uk.co.bbc`), and a **shelf** is a stretch of that row. A shelf has up to three librarians and one catalogue, which covers every site on it. Each site keeps its own to-do lists, rate limit, postings and leases there. A network starts with one shelf. A shelf that is too heavy is cut in two just before the site where its load reaches the halfway mark, and that site and the ones after it go to a new shelf with librarians of its own. One site is never cut in two. Every peer holds the map of shelves, and a peer with an old map is told where a site went. *(Decided: see [decision 67](../decisions/067-sites-share-a-shelf.md). Proposed: what a shelf's load is, and how a split is carried out.)*

### Choosing the librarians

Each shelf has up to three **librarians**: one active, the others standing by. "A site's librarians" are those of its shelf. They are worked out from the shelf's name and the last fixed list of reliable peers, like every role ([decision 62](../decisions/062-every-role-is-worked-out.md)), so every peer reaches the same answer: the shelf ranks the reliable peers by a fingerprint of its name and each peer id, weighted by the bandwidth each one offers, and the first three that are open peers and belong to different members keep its catalogue. Every peer that fetches a site has to reach them, and only an open peer can be reached by every other peer. Where that leaves a place empty, the ranking is gone down again: first taking peers that are not open, still from members that have none of the three, and then any reliable peer. *(Decided: see [decision 26](../decisions/026-librarian-quorum.md).)* Each shelf has librarians of its own, so no peer is in charge of the network. Where a network has three reliable peers or fewer, every shelf has the same librarians. When a peer leaves the list, the shelves it kept each change by one librarian, and few others move. *(Proposed: the ranking by fingerprint.)*

**A shelf's three librarians belong to three different members,** so no one member keeps all of a shelf's catalogue. A peer whose member already has one of the three is passed over. Where fewer than three members have a reliable peer, as in a lab where one person runs every machine, the rule gives way and one member's peers fill the places that are left. *(Decided: see [decision 26](../decisions/026-librarian-quorum.md).)*

### Bandwidth offers

Bandwidth is what keeping a catalogue costs: every matching link a crawl finds passes through the active librarian. So a peer that offers twice the bandwidth comes among the first three about twice as often, up to a cap. The list of reliable peers carries each peer's offer, so everyone ranks with the same numbers, and a changed offer counts from the next list. No peer's offer counts for more than ten times the middle offer on the list, so one large claim cannot put a peer among the first three everywhere. *(Decided: the weight. Proposed: the cap, a setting in the network record.)*

### What a librarian keeps

A librarian does three chores for each site of its shelf: it keeps the to-do list (the frontier: addresses found and not yet fetched in this crawl), it hands out the work at the site's rate limit, and it keeps the list of which peers hold which part, topping up the parts that have too few copies (see [storage](storage.md)). It has no say over content or membership.

**Where the catalogue is kept.** In a small database file on each librarian's disk, the same embedded database every peer uses for its settings. There is one for each shelf. Per site it holds the crawl requests being served, the to-do list (address, state, who has it, when the lease runs out), each lease with when it was handed out and how it ended, the progress counts, which peers hold which part, and the list of segments in each part.

## Catalogue agreement and quorums

### A quorum has it first

The active librarian writes each change to the catalogue as a numbered entry and sends it to both standbys. It acts on the entry only once a quorum of the shelf's librarians hold it, which with three is itself and one standby: before it hands out a lease, accepts the links a peer returned, or takes in a crawl request. So every entry that was acted on is held by two of the three, a takeover loses nothing, and no link a peer returned goes missing. It costs one exchange for each lease, not for each page, so a site is fetched as fast as before. *(Decided: see [decision 63](../decisions/063-a-standby-has-it-first.md).)*

### Quorum sizes

A quorum is more than half of the shelf’s librarians, including the active one. The two sides of a split cannot both hold two of three, and a librarian that has been replaced gets nothing confirmed. So if the network splits, and while both sides hold the same fixed list, at most one side keeps handing out work, from the first moment, and the site's crawl pauses on the other until they can reach each other again. Where a network has fewer than three reliable peers, a shelf has the librarians there are: one works alone and a second joins it when a fixed list gives one, and two need each other and a third joins them when a fixed list gives one. *(Decided: see [decision 26](../decisions/026-librarian-quorum.md), [decision 63](../decisions/063-a-standby-has-it-first.md), [decision 68](../decisions/068-librarians-agree-by-raft.md), [decision 72](../decisions/072-a-network-grows-from-one-peer.md), [decision 73](../decisions/073-only-the-list-changes-a-shelfs-librarians.md).)*

| Librarians on the shelf | Needed to act |
|---|---|
| 1 | The one librarian |
| 2 | Both librarians |
| 3 | Two librarians |

### Confirming the active copy

The active librarian holds each ask, return and crawl request until a quorum of the shelf's librarians has confirmed, after it arrived, that it is still the active one, and its own copy holds every entry they had committed by then (Raft's read index, which needs the first entry of its term committed). Only then does it send a lease, new or again, accept a return, or give a receipt, and not once it has stopped or lost its place, even part way through what it held.

While it is handing its role to another, it starts nothing new, keeps the peers waiting for a lease in line in case it is called off, and answers nothing it was holding for that confirmation; what it had already proposed, and a quorum then holds, it still answers, because that entry is in its term and the librarian taking over holds it too. So a librarian that was cut off, or one just voted in whose copy has not caught up, answers nothing from an old copy.

A peer that asks while it holds a lease is sent that lease, unless the librarian has already proposed that it ran out, and is never put among the peers waiting for one, and a peer that waited keeps its place in line when a lease meant for it is not handed out. *(Proposed)*

### Raft, disk and whole copies

How the three hold the same entries, and how one of them at a time is active, is Raft's: a method made for exactly this, proved, and run in many databases. The program uses the raft-rs library for it, and our own code says what each entry means. Our code hands a message to Raft only when its sender is one of the shelf's librarians, by the last fixed list of reliable peers it holds, and a librarian writes down what it promised before it answers, so it still knows after a restart. A fault in raft-rs, or anywhere in a librarian's work for one shelf, stops that shelf on that peer and nothing else. *(Decided: see [decision 68](../decisions/068-librarians-agree-by-raft.md).)*

#### Raft limits and timing

*Proposed details.* The library is pinned to commit `b7a2521` of raft-rs, as it has had no release since 2023 and is still worked on.

A whole copy of a catalogue, whether Raft sends it to a librarian that fell behind or a new librarian takes it in a handover, goes in pieces of 1 MiB, one at a time: the taker asks for the next piece once the last one arrived, asks again after 2 seconds when none came, goes on where it was when it was cut off, and writes nothing to disk until the copy is whole and adds up.

A whole copy holds at most 1 GiB. It takes about 75 bytes for each page of a running crawl with addresses of about 60 bytes, so a shelf's running crawls can hold about 14 million pages in all, and fewer with longer addresses. A copy of a million pages, 72 MiB, goes in 73 pieces and takes 7.4 seconds at a round trip of 100 ms; a whole gigabyte takes about 100 seconds. A librarian that cannot send or take a whole copy counts it in what it reports.

A single Raft message other than a whole copy is at most 17 MiB, enough for the largest input of 16 MiB. A message holds together before Raft sees it: no entry of no term, no append of no term past the start of the log, no whole copy at or below what is already committed here, and nothing committed past the end of the log.

What one round of Raft's work writes to disk is saved as one unit: the storage promises that after a crash it holds all of a unit or none of it, and never a later unit without an earlier one. A librarian that starts again applies what its disk holds as committed before it does anything else, and a librarian refuses to start from a disk whose term is older than its last entry.

A librarian's Raft ticks every tenth of a second, the active librarian is heard from every second, and a standby that has heard nothing for five to ten seconds, the wait drawn at random, calls a vote. A real peer draws the seed of that wait at random when it starts, and the pretend network mixes its seed with the librarian's place in the line, so that two librarians never time out together for ever.

A catalogue keeps a whole copy of itself every 1,000 entries and drops the entries before it.

### Reading the catalogue

Any one of the three says which peers hold a site. An old answer does no harm: a holder that is gone does not answer, and the asking peer tries another. *(Decided)*

### Tracing work

Every message about crawl work names the work it is about: its crawl request, its crawl once it has one, and its lease once it has one. So what two peers wrote about the same work can be put side by side. What is true for everyone is in the tables: a capture says how long its answer took, and `leases` has a row for every lease, answered by the site's librarians and kept for 30 days after the crawl ends. What one peer saw is in its diary (see [peers](peers.md)). *(Decided: see [decision 65](../decisions/065-what-is-written-down.md).)*

## Replacement and handover

Two of the three can also act together to replace the active one, and only a new fixed list of reliable peers changes which peers the three are. The wait before a stuck one is replaced is a setting in the network record. *(Decided: see [decision 26](../decisions/026-librarian-quorum.md), [decision 73](../decisions/073-only-the-list-changes-a-shelfs-librarians.md).)*

### An unreachable active librarian

When the two standbys cannot reach the active librarian, they vote, and one of them becomes active: one that holds every entry that was acted on.

### A stuck active librarian

A full disk or a fault can leave a librarian online and doing nothing. A fetching peer that asked it for work and got none tells a standby. A standby that has heard so, and sees in its copy of the catalogue that no work went out for ten minutes while pages wait, calls a vote.

Pages wait only on a site with room under its rate: on a site so slow that one lease takes its whole rate, the pages behind it are not work owed until that lease ends. The pages of a lease held past its time wait too, though the catalogue still shows them out: a stuck librarian does not run its leases out, so when every page left is out on a lease, or no site with pages left has room, a lease past its time is what shows the work owed. Without the word of a peer, a shelf whose pages wait only because no peer is free would change its active librarian every ten minutes for nothing.

Before it calls the vote, the standby asks the other two whether they judge the same, and calls it only once one says yes: the vote raises the shelf's term, and Raft unseats an active librarian on any message of a higher term, so a call nobody agreed with would unseat a librarian that works. Any librarian agrees, the active one included, when its own copy shows pages waiting, or a lease past its time, and no lease handed out for the whole wait: that is a fact in the catalogue, the same on every copy. So two librarians, or three with one away, can replace a stuck one.

The question and the agreement name the term and the last lease handed out, and the standby calls the vote only if both still hold when the agreement arrives. It asks again after five seconds when no answer came. A vote that asks the others to ignore that they still hear the active librarian is passed to Raft only when it comes as a stuck call that the librarian receiving it agrees with, or as part of stepping back.

A peer that sent the active librarian anything, an ask, a return or a question about its board, and got no answer, tells the standby it turns to next, and that is its word: it comes with that request, for a lease, for a board, or to return a lease. So a stuck librarian is replaced also while every peer is busy returning to it.

The ten minutes are counted on each librarian's own clock, from when it last saw a lease handed out, pages start to wait on a site with room, a whole copy taken with pages waiting, or the active librarian change, and for a lease past its time from when that time passed, which each librarian counts as the lease's length and 5% from when it saw the lease handed out, or from when it started or took a whole copy.

A forced vote that fails, or two standbys that call at once, end in an ordinary vote that any of the three may win: that costs one needless change of active librarian and loses nothing, and is not built against. *(Proposed)*

### An overloaded active librarian

Keeping catalogues counts against a peer's bandwidth offer like its other work. An active librarian that is over its offer hands the role to another and stays on as a standby: first to one it has heard from lately, and to the other when that one does not take it *(Proposed)*. If all three are over theirs, the shelf's sites are crawled as fast as they can carry.

**One librarian of three alone replaces nobody.** It cannot tell whether the other two are gone or whether it is the one cut off.

### A missing librarian

Two librarians do not bring in a third by themselves. When one of the three is gone, the shelf keeps working, because two of three answer, until a list of reliable peers that leaves the lost one out is fixed: 12 to 18 hours. That list gives the next peer in the shelf's ranking whose member has none of the three, or the next peer of any member where there is no such peer. Every peer works out the same one, so a librarian can check a new one against the list and need not take its word. One that was away and is still on the list still has its place when it comes back.

### A new fixed list

[Decision 73](../decisions/073-only-the-list-changes-a-shelfs-librarians.md) gives the handover rules, including how copies are ordered, readiness across earlier fixed lists and voting before and after the first change.

A shelf's librarians are those the last fixed list gives, and there is one way for them to change. A librarian that learns of a later fixed list that gives the shelf other librarians stops under every older list, and writes that to disk also where it holds no catalogue: it hands out no work and confirms nothing, and keeps the copy it holds.

The new ones ask the old ones for the catalogue, and take the newest copy there is, sent in pieces. A new librarian is ready once it holds every fixed list of the shifts a peer keeps from the one its copy was started under, a quorum of the old ones have answered, and it holds, whole, a copy at least as new as any of them offered: then the old cannot act any more, and its copy has every change that was ever acted on.

The new ones then start the catalogue again by Raft, under the new list: the first change of the one voted in is its copy, which is the newest among them, and it acts on nothing until a quorum of them hold it.

Where the list keeps a quorum of the old ones, they hold the catalogue already and the shelf stops for a moment. Otherwise its crawls pause for as long as a copy takes.

Every message between a shelf's librarians names the list the catalogue was started under, and one that names an older list is refused. A lease is known by that list and its number, and its return is taken only where the catalogue holds it as out. *(Decided: see [decision 73](../decisions/073-only-the-list-changes-a-shelfs-librarians.md).)*

#### Handover transfer details

*Proposed details.* The peer tells each librarian the oldest list of the shifts it keeps, and from which list on it holds every fixed list there is. A new librarian asks again every 2 seconds the old ones that have not answered. When the old ones that offered the newest copy stop sending its pieces, the new one counts them as not having answered, asks them again later, and meanwhile takes the next newest copy.

Once a librarian holds a first change, it takes no newer copy, so that the others can always take the copy the first change names.

The one voted in sends Raft's own empty change only together with its first change, in one message and one saved unit, and a librarian refuses an append that starts its log without a first change. It takes a first change only from an append that starts its log, never as the active librarian of that append's term, and never once its catalogue has started, and it refuses an append that would put one anywhere else in its log. A librarian takes the copy a first change names in the same saved unit as the append that carries it, and only while Raft would still take that append, so no librarian holds a change under the new list without its first change, or a first change without its copy.

A message of an older catalogue is refused. An ask for the catalogue or for a piece of a copy is answered only while every later fixed list the old one holds gives the shelf the same librarians as the list it names: a librarian that kept its catalogue because a later list gives the shelf the same librarians still names the list it was started under, and the old ones it asks may already hold that later list.

A copy is named by the list it was started under, its last change, its length and its SHA-256 fingerprint, and one whose pieces do not add up to that name is dropped. When an old librarian no longer holds the copy it offered, the new one forgets that offer and asks it again.

A librarian whose catalogue has started answers an ask with its copy as it stands now. One whose catalogue under that list has not started, also where it holds a first change, answers with the copy it held before, under that copy's own name, and keeps that copy when it stops.

A librarian taking the copy a first change names takes it from the one that sent the change, and gives up after two misses, to take the newest again. It takes the newest again too when that copy comes too late to be taken, and whenever it holds no first change and is taking no copy.

A librarian drops a copy it gives in pieces once the taker holds it or has asked for nothing for 8 seconds, and sends one that fell behind no newer whole copy while it is still taking one. It drops the copy it started from once Raft no longer holds the change that names it.

### Losing two librarians

If a second of a shelf's librarians is lost before a fixed list has left the first out, the one that is left cannot act. The crawls of the shelf's sites pause, and it keeps the catalogue. The next list of reliable peers, or the one after, leaves the lost ones out, and is fixed a shift later, as long as new lists are being worked out. The librarians it gives ask the old ones for the catalogue. No quorum of the old answers, but the ones that do not answer are ones the list has left out, so after five minutes the new ones go on with the newest copy they got, which is that of the one that was left. A new librarian keeps waiting for an old one that the list still names as a reliable peer. The last changes that were acted on may be missing from the copy they start from, so pages may be fetched twice, and a crawl request that was taken in among them, or any running crawl where the new ones started empty, is gone and has to be asked for again: the receipt a member holds does not bring it back. No capture is lost by it. *(Decided: see [decision 26](../decisions/026-librarian-quorum.md), [decision 73](../decisions/073-only-the-list-changes-a-shelfs-librarians.md). Proposed: the five minutes.)*

### Losing all three librarians

If all of a shelf's librarians are lost before a fixed list has left any out, its catalogue is lost with them. The running crawls of its sites end and have to be requested again. *(Decided: see [decision 26](../decisions/026-librarian-quorum.md).)*

### Restoring the list of parts

A catalogue that was lost, or set back because its old librarians were gone, no longer says truly which parts a site has and who holds them. Each peer that holds parts of the shelf's sites tells the shelf's librarians what it holds, and where the holders' word is newer than the catalogue, the librarians take it. Until then a holder refuses a stretch it does not hold as the catalogue lists it, and a query of the site fails loudly. So the data is what is true, and the list of parts can be made again from it. After the wait, two new librarians that got no copy can start an empty catalogue though the third holds one: every old librarian was left out, so each of the two is ready, and two with no copy are even, so they vote for each other (rules 3, 4 and 5 of [decision 73](../decisions/073-only-the-list-changes-a-shelfs-librarians.md)). *(Decided: see [decision 73](../decisions/073-only-the-list-changes-a-shelfs-librarians.md). Proposed: how the holders report their parts, built with the list of parts.)*

## Weaknesses accepted on purpose

Named, and not built against until they are seen. *(Decided)*

| Weakness | What we would do if it is misused |
|---|---|
| A peer can report a page it never saw. | Fetch a share of pages twice, with a second peer chosen at random from another member's. |
| Rate limits protect a site, not a server. Many small sites on one shared server each get their own limit. | Limit per server address as well. |
| A librarian can lie: hold work back while reporting progress, or hand out work faster than the site's limit. It can also make its shelf's catalogue start empty or be replaced, with a whole copy or a first change it made up, which loses the running crawls, to-do lists and rates of the shelf's sites, and the loss lasts after it stops being a librarian ([decision 68](../decisions/068-librarians-agree-by-raft.md)). It never loses a capture, and it cannot forge a crawl request, a capture or a removal, because each is signed by someone else. | Have the standbys compare a sample of the catalogue with what the holders have. Until then a lie shows in `captures`, to whoever looks, and an admin removes the librarian's member. |
| A peer can fetch faster than its lease's pace, or return a lease at once after its last request, and a site then gets more than its rate from it. | Compare the times of a lease's captures with its pace, and give no more leases to a peer whose captures come closer than its gap. |
| A peer's bandwidth offer is its own word, and nobody checks it. A member can claim more than they have, to keep more catalogues. | Check what peers deliver against what they offer. Until then the cap limits it, a peer that cannot keep up steps back or is replaced as stuck, and admins can see every offer in `peers`. |
| A member can aim at a shelf: make peer keys until one ranks among the shelf's first three, and keep that peer online until it is reliable. It gets one seat of three. | Rank members instead of peers, by a fingerprint of the shelf's name and the admin's signature on the member id, which nobody can know in advance. |
| Peers that share a network address, such as a member's machines at home or many members behind one university or provider address, each keep one visitor's pace, so a site sees that address send more than one visitor would. The slowdown catches a site that shows strain. | Peers at one address find each other and split one allowance between them. |
| Nothing limits how much a member requests. | Give each member a budget that grows with what their peers have contributed. |
| A few members acting together can lift a site past a low site minimum. | Count only members whose peers have contributed. |
