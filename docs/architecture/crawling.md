---
topic: crawling
summary: "Crawl requests, patterns, crawls, which sites a peer works on, librarians, leases, rate limits and quorum."
decisions: [2, 7, 8, 9, 10, 26, 29, 30, 32, 35, 36, 37, 40, 41, 42, 43, 48, 53, 56, 61, 62, 63, 64, 65, 66]
---

# Crawling

How a member's crawl request becomes captures: what can be asked for, who hands out the work, and how fast a site is fetched.

**A site is the unit.** A site is a registered domain, such as `example.com` or `wikipedia.org`, worked out with the public list of domain suffixes, using its registry entries such as `com` and `co.uk` and not the ones added by hosting companies. Every host name under it, such as `shop.example.com` or `en.wikipedia.org`, belongs to that site and appears in `hosts`. Crawl requests, crawls, librarians, rate limits and storage are all organised by site. *(Decided: one concept. Proposed: the details.)*

One consequence: a crawl request for a domain that hosts many people's sites, such as `wordpress.com`, covers every site hosted there, under one rate limit.

**A crawl request.** A member requests an address pattern, and their peer sends a crawl request note, signed with the member key, straight to the three librarians of the site it names. It is not sent to every peer. The member waits only for their receipt, not for the crawl. If fewer than two of the three can be reached, the peer keeps the note and tries again until two have it, or all of them where a site has fewer than three. *(Proposed: the retry.)* A pattern is always written the same way, and `*` matches anything, including slashes. *(Decided: always a pattern, with an optional page cap. Proposed: the details.)*

- `*.example.com/*`: every page on every host of the site, including `example.com` itself.
- `example.com/*`: every page on that one host.
- `en.wikipedia.org/wiki/*`: one path on one host.
- `en.wikipedia.org/wiki/*/world`: a wildcard in the middle.
- `example.com/foo/bar/12`: a pattern with no `*` matches only itself, so it is one page, fetched once.

The site is worked out from the pattern. `--from` names a page to start from. `--limit` caps how many pages a crawl request captures, and the network record sets a ceiling no crawl request can exceed. A member can also request a file of patterns, one per line, each with its own limit if needed, up to 10,000 lines at a time. Single addresses are just patterns without a `*`, so there is only one kind of crawl request. Crawl requests are the only way anything enters the corpus. Every crawl request is scheduled at once; how soon it comes back depends on how busy the network is. *(Decided)*

**A crawl.** Each crawl request is served by one crawl. Where it starts: *(Decided)*

- A pattern that begins with `*.`, such as `*.example.com/*`, starts at the front page of the name that follows.
- Any other pattern starts at its fixed part, before the first `*`.
- If that address gives nothing, the host's front page is fetched once, to look for matching links.
- `--from` names a starting page instead.
- A starting page that does not match the pattern is fetched only to find links. It is not kept.

From there the crawl follows only links that match the pattern and captures each page once; a link to the `http` or `https` form of a page already seen is not followed (decision 36). A link is whatever a browser would navigate to, on any page, error pages included, and from S2 a link in a sitemap or a feed; decisions 36 and 48 list them, and decision 36 says how a crawl carries on after the program stops. So a pattern limits both what is captured and what is followed: a matching page that is not linked from the start or from another matching page is not found, and neither is a host that nothing links to. The crawl ends when nothing is left to fetch or the limit is reached. Nothing repeats by itself: to crawl a site again, a member requests it again. A crawl request whose scope is already covered by a running crawl joins that crawl, and the crawl records every crawl request it serves. *(Decided: crawl by links, each page once per crawl, no intervals, patterns and limits. Proposed: the rest.)*

**One spelling per address.** The same page can be written many ways: `https://EXAMPLE.com:443/shoes?utm_source=mail#reviews` and `https://example.com/shoes` are one page. So every address is put into its **normal form** before the crawl checks whether it has seen it, and the crawl fetches the normal form, once. Patterns are matched against it too. *(Decided)*

- Always: the scheme and host name are lowercased, the default port and the `#fragment` are removed, `.` and `..` are resolved, percent-encoding is made consistent, and an empty path becomes `/`.
- Also: query settings are sorted by name, keeping the order of settings with the same name; tracking settings (`utm_…`, `gclid`, `fbclid`, `msclkid`, `mc_eid`, `mc_cid`) and session ids (`PHPSESSID`, `JSESSIONID`, `ASPSESSIONID…`, `CFID`, `CFTOKEN`) are removed; and an empty query is removed.
- Left as written: upper and lower case in the path and query, which often name different pages, such as `/wiki/Red_Dwarf` and `/wiki/Red_dwarf`. A trailing slash and `www.` are left too: a site that treats them as the same nearly always redirects, and the crawl follows the redirect.

The address as it was linked is kept beside the normal form, so a wrong rule shows in the data. A site that adds other session ids to every link makes new addresses without end, and the page cap ends that crawl.

**Many sites at once.** Crawls of different sites run in parallel. Each is crawled as fast as its rate limit and the free capacity allow. *(Decided)*

**Which sites a peer works on.** Any member can ask for a crawl of any site, and it is scheduled at once. No list says which sites may be crawled. What differs is which peers do the work. *(Decided: see decision 41.)*

- Each peer has a **site minimum**: how many members must have asked for a crawl of a site. The peer fetches and keeps a site only when the site meets it.
- 0 means no minimum, and it is 0 by default, which is every site. The default is in the network record, `owc peer join` proposes it, and `owc peer offer` changes it. A cautious member sets a higher number.
- **A member's own peers always take the member's own crawl requests,** whatever their site minimum: they fetch for them and keep what was fetched. So a member can always bring in a new site.
- **One member counts once,** however many peers they run and however often they ask. A member who wants a site crawled more widely asks for it too.
- A site few peers will work on is crawled more slowly and has fewer copies (see [storage](storage.md)). It gains helpers as more members ask for it.
- Keeping a site's catalogue is not covered. A librarian holds a site's list of addresses, never its pages.
- A peer whose minimum is raised stops taking work for the sites that no longer meet it, and gives up each part it holds of them once another peer has it. *(Proposed)*

The members who asked for a site are in `crawl_requests`. How many sites link to a site is not a minimum: the count would have to be kept in step across the network, for every site (decision 41). *(Decided)*

**Who does what.** Every member crawls. *(Decided)* How the work is handed out is proposed:

- Each site has three **librarians**: one active, the others standing by. They are worked out from the site name and the list of reliable peers, like every role (decision 62), so every peer reaches the same answer with no election: the site ranks the reliable peers by a fingerprint of its name and each peer id, weighted by the bandwidth each one offers, and the first three that are open peers and belong to different members keep its catalogue. Every peer that fetches the site has to reach them, and only an open peer can be reached by every other peer. Where that leaves a place empty, the ranking is gone down again: first taking peers that are not open, still from members that have none of the three, and then any reliable peer. *(Decided: see decision 26.)* Each site has different librarians, so no peer is in charge of the network. When a peer leaves the list, the sites it kept each change by one librarian, and few others move. *(Proposed: the ranking by fingerprint.)*
- **Bigger peers keep more catalogues.** Bandwidth is what keeping a catalogue costs: every matching link a crawl finds passes through the active librarian. So a peer that offers twice the bandwidth comes among the first three about twice as often, up to a cap. The list of reliable peers carries each peer's offer, so everyone ranks with the same numbers, and a changed offer counts from the next list. No peer's offer counts for more than ten times the middle offer on the list, so one large claim cannot put a peer among the first three everywhere. *(Decided: the weight. Proposed: the cap, a setting in the network record.)*
- **A site's three librarians belong to three different members,** so no one member keeps all of a site's catalogue. A peer whose member already has one of the three is passed over. Where fewer than three members have a reliable peer, as in a lab where one person runs every machine, the rule gives way and one member's peers fill the places that are left. *(Decided: see decision 26.)*
- A librarian does three chores for its site: it keeps the to-do list (the frontier: addresses found and not yet fetched in this crawl), it hands out the work at the site's rate limit, and it keeps the list of which peers hold which part, topping up the parts that have too few copies (see [storage](storage.md)). It has no say over content or membership.
- **How a crawl starts.** The to-do list begins with the crawl's starting address. The first batch is that one page. The peer that fetches it returns the links it found that match the pattern. The librarian drops the ones already seen, and adds the rest to the list. Batches grow as the list grows.
- Work is handed out as **leases**: short-lived permissions to fetch a few addresses, at a stated pace. A peer returns the links it found to the librarian: only those that match the crawl's pattern, each one once per lease, and compressed, which leaves a small part of what the pages held *(Proposed)*. It returns its captures to the part's **sealing peer**: one holder of that part of the site, a reliable peer where one is willing to hold it. The sealing peer accepts captures only under a lease the librarian confirms is current, and seals segments. It numbers each capture and passes it at once to the part's other holders, which write it to their own open files in that order, and it confirms the capture to the fetching peer only when a second holder has stored it. Until then the fetching peer keeps the capture. Where a part has only one willing holder, the sealing peer confirms once it has stored the capture itself (decision 42). Every holder seals the same segments from the same captures, so every copy is identical. A lease is done when both its captures and its links have been accepted.
- A lease not returned in time goes to another peer. If the first peer returns late, its captures are dropped. So each page has one capture per crawl, but a site may occasionally see a page fetched twice. The time a lease runs out is on the librarian's clock, and the peer stops fetching at it on its own, so the clocks of peers and librarians must be close. *(Proposed)*
- **Which addresses a lease gets.** The oldest running crawl of the site goes first. Addresses from a lease that ran out, or that a peer returned unfetched, go back to the front of the to-do list. A lease's pace is the most a peer may send to the site, or the room left under the site's rate if that is less, and the librarian shares the addresses waiting among the peers that came, up to about 20 each, so a small crawl is spread over its peers at once. When the network's rate is lowered, the leases already out keep their pace until they end. *(Proposed)*
- **A crawl request that joins a crawl** has the same pattern and starting page as a running crawl, and a limit no higher than its own. A crawl's limit counts the addresses it has kept on its to-do list, fetched or not, so it takes no new ones once the limit is reached, and ends when the leases still out come back. *(Proposed)*
- Peers do not pass found links straight to each other, because two things need one place that sees everything: the list of pages already seen, so that nothing is fetched twice, and the rate at which the whole network is hitting the site.
- Work goes only to peers whose site minimum the site meets, and to the peers of the members who asked for the site. A peer picks up a site only when it has capacity to spare, and it holds one lease for a site at a time. A peer that fails its share of a site is probably not the right peer for it, and its work goes to another. *(Decided)*
- **Work is posted, and peers come to it.** A librarian never looks for peers. Every reliable peer keeps a **board**: one **posting** for each site it is the active librarian of that has room for more fetching peers, saying the site, how many more peers it has room for, how many pages are left, and how long it has waited. A free peer keeps a line open to some reliable peers and is told when their boards change, so a new posting is seen at once by every peer watching, and where free peers are watching, a crawl of a hundred pages has them within about a second. Nothing is sent to every peer. *(Decided: see decision 64.)*
- **Who chooses what.** The peer picks the posting: its own member's crawl requests first, then the site with the fewest pages left, so a small crawl goes ahead of a large one. The librarian chooses among the peers that came and decides how large the lease is. A peer that is working a site gets its next lease from the site's active librarian, whichever peer that is by then, and reads no board for it. *(Decided: see decision 64. Proposed: a lease is about 20 addresses and lasts about a minute, a free peer watches up to a few dozen boards picked at random, a librarian takes peers in the order they came, and a peer watches a board by asking and waiting: the reliable peer answers when its board changes, or after half a minute.)* A peer that asks while no lease can be given waits in that order, for up to half a minute, and is then told there is no work. A posting does not say how many members asked for its site, so a peer cannot check its site minimum against the board: the librarian checks it when the peer asks, and a peer it turned away leaves that site out of its next picks. *(Proposed)*
- **Fetching is not a role.** Nobody needs to find a fetching peer, so no list names them. The lease is the short turn a peer takes on a site. *(Decided: see decision 64.)*
- **Built to be tuned.** What a posting says, how a peer picks, and how a librarian chooses are three rules, each kept in one place in the program. A pretend network of many peers measures a change to any of them. *(Decided: see decision 64.)*

**Where the catalogue is kept.** In a small database file on each librarian's disk, the same embedded database every peer uses for its settings. Per site it holds the crawl requests being served, the to-do list (address, state, who has it, when the lease runs out), each lease with when it was handed out and how it ended, the progress counts, which peers hold which part, and the list of segments in each part.

**A standby has it first.** The active librarian writes each change to the catalogue as a numbered entry and sends it to both standbys. It acts on the entry only once one of them has confirmed that it wrote it down: before it hands out a lease, accepts the links a peer returned, or takes in a crawl request. So every entry that was acted on is held by two of the three, a takeover loses nothing, and no link a peer returned goes missing. It costs one exchange for each lease, not for each page, so a site is fetched as fast as before. *(Decided: see decision 63.)*

- Each takeover raises a turn number, and a librarian refuses entries from an earlier turn. A new active librarian first takes from the other one any entries it lacks. *(Proposed)*
- A standby that fell behind asks for the entries after its last one. A newcomer, or one too far behind, takes a whole copy. *(Proposed)*
- **Who is next in line.** The three are kept in the order of the site's ranking, and the active librarian of turn *t* is the one at place *t* counted round the three, so turn 0 is the first in the ranking and each takeover goes to the next. A standby agrees to a new turn only once, and only when it too cannot reach the active one or sees it stuck. The one taking over compares its entries with the other's, by the turn of the last entry and then its number, and takes the further of the two before it acts. Where the two differ in a way entries cannot mend, such as a librarian that comes back with entries the others never had, it takes a whole copy. Entries it took from an earlier turn count as acted on once a standby has confirmed the first entry of its own turn. *(Proposed)*
- **A crawl request that reaches a standby** is answered with the librarian it believes is active. Only the active one gives a receipt, and only once a standby has written the crawl request down, so one receipt shows that two hold it. *(Proposed)*
- **A return that is sent again,** because its answer was lost or the active librarian changed, gets the same answer as before. So a return whose entry a standby holds, but whose answer never reached the peer, is accepted by the new active librarian. *(Proposed)*
- **Bringing in a third.** Each standby tells the others, in the short message it sends them every second, which librarian it has not heard from for the hour. The active librarian writes the newcomer in only when the other standby says the same, and counts the newcomer's confirmations only once that standby holds the change. With two librarians, nobody is replaced or brought in. *(Proposed)*

**What is written down.** Every message about crawl work names the work it is about: its crawl request, its crawl once it has one, and its lease once it has one. So what two peers wrote about the same work can be put side by side. What is true for everyone is in the tables: a capture says how long its answer took, and `leases` has a row for every lease, answered by the site's librarians and kept for 30 days after the crawl ends. What one peer saw is in its diary (see [peers](peers.md)). *(Decided: see decision 65.)*

**Quorum.** A librarian hands out work only once one of the site's other librarians has written it down: two of three, which is a quorum, the rule clusters of servers use. The two sides of a split cannot both hold two of three, and a librarian that has been replaced gets nothing confirmed. So if the network splits, at most one side keeps handing out work, from the first moment, and the site's crawl pauses on the other until they can reach each other again. Where a network has fewer than three reliable peers, a site has the librarians there are: one works alone, and two need each other. *(Decided: see decisions 26 and 63. Proposed: fewer than three.)*

Two of the three can also act together. Both waits are settings in the network record. *(Decided: see decision 26.)*

- **A stuck active librarian is replaced.** The next in line takes over when the two standbys cannot reach the active one, or when they see in their copy of the catalogue that it has handed out no work for ten minutes while pages wait. A full disk or a fault can leave a librarian online and doing nothing, and this covers it.
- **A missing librarian is replaced.** When one of the three has not answered for an hour, the other two bring in the next peer in the site's ranking whose member has none of the three, or the next peer of any member where there is no such peer, with a note that both sign, and give it a copy of the catalogue. Nobody chooses the newcomer, and any peer that sees the note accepts it. If the missing one comes back while it is still on the list of reliable peers, it copies the catalogue and takes its place again, and the newcomer steps out. The site keeps working throughout, because two of three answer.
- **An overloaded active librarian steps back.** Keeping catalogues counts against a peer's bandwidth offer like its other work. An active librarian that is over its offer hands the role to the next in line and stays on as a standby. If all three are over theirs, the site is crawled as fast as they can carry.
- **One librarian alone does neither of the first two.** It cannot tell whether the other two are gone or whether it is the one cut off.

**Reading needs no quorum.** Any one of the three says which peers hold a site. An old answer does no harm: a holder that is gone does not answer, and the asking peer tries another. *(Decided)*

**Losing two at once.** If two of a site's librarians are lost within the same hour, the one that is left cannot bring anyone in. The crawl pauses, and it keeps the catalogue. The next list of reliable peers, or the one after, leaves the lost ones out: within about 12 hours, as long as new lists are being worked out. The new librarians take the catalogue from the one that is left, and the crawl carries on. *(Decided: see decision 26. Proposed: how long it takes.)*

**Losing all three.** If all of a site's librarians are lost within the same hour, its catalogue is lost with them. Its running crawl ends and has to be requested again, and the peers holding its parts report them to the new librarians, once a list has left the lost ones out. *(Decided: see decision 26. Proposed: how the holders report their parts.)*

**Rate limits.** Two apply to every fetch. *(Decided)*

- **Per peer, per site.** One peer never sends more than this to one site. Each peer counts as its own visitor, even when it shares a network address with other peers (decision 40).
- **Per network, per site.** All peers together never send more than this. The site's active librarian enforces it, and each lease carries its pace, so the limit governs actual fetches and not only how fast work is handed out. Because a librarian needs a quorum to hand out work, a split network cannot double the load.

So adding peers does speed up one site, until the network's limit for that site is reached. After that, more peers only help other sites.

The numbers in the network record are ceilings. Below them, the network finds each site's real limits by watching two signals. *(Decided)*

- **A jump in the site's response time**, seen across peers, means the site as a whole is near its limit. The librarians slow the whole network down for that site.
- **"Too many requests" answers to one peer** mean that peer has reached what the site allows a single visitor. That peer slows down, and the others carry on.

Until a network record sets them, the program uses its own ceilings: 1 request a second per peer per site, one at a time, at most 24 MiB of document, 10 seconds to connect, 30 seconds for the whole response, and 1,000,000 pages per crawl. *(Decided)*

Below its ceiling, a peer slows down for a site by itself. A "too many requests" answer, a server error, a failed connection or name lookup, or an answer more than three times slower than the site's recent ones doubles the peer's wait before its next request to that site, up to 15 minutes, and a `Retry-After` header is honoured up to the same limit. Each answer after that brings the wait a tenth of the way back to the ceiling. *(Decided)*

When a peer's own address is in trouble, with blocks or "prove you are human" checks from many sites at once, it slows down for every site, before the people who share its connection notice. The rules for telling that are open: they need the fixed rules for a response that is not the real page. *(Decided: the slowdown, see decision 40. Open: the rules.)*

No setting turns the limits off. Separate networks do not know about each other, so their loads add up, even from peers on one machine, and we say so.

**What the program always refuses.** Addresses that are not public `http` or `https`. Private, local and internal network addresses, checked at every redirect. Sending credentials, including a user name or password written in an address, filling in login forms or paying. Responses over the size limit. Pages and hosts on the network's blacklist (see [removal](removal.md)).

**How the program introduces itself.** Every request sends `User-Agent: OWCBot/<version> (https://github.com/ekkuleivonen/open-web-corpus)`, in the form the Wikimedia User-Agent Policy asks for, and `Accept-Encoding: gzip`. It never pretends to be a browser. *(Decided)*

**What a network decides.** Whether robots.txt is honoured. The main network will not honour it: the public web is whatever a person can see without logging in or paying, and what a person may open in a browser, their code may open too. *(Decided)*

**Later capability.** Rendering pages in a browser becomes a capability in the network record (stage SX). When a network turns it on, it is on for the whole network. A peer says whether it has a browser it can use, as it says how much memory it has, and work that needs one goes to the peers that have one (decision 40). Every capture names how it was fetched, so they can be told apart. Only the finished page is kept, as text. A rendered page counts as one request against the rate limits, however many files the browser loads for it; the browser loads no images, video or fonts, and the slowdown a peer makes by itself watches every answer the browser gets from the site (decision 60).

**Bot blockers are not got past.** OWC fetches over plain HTTP, and later in a browser, and nothing more. A page behind a bot blocker or a "prove you are human" check is captured as it came back, and the flagger flags it `blocked`. *(Decided: see decisions 53 and 59.)*

**No budget for crawl requests, for now.** Any member may request as much as the network can carry. If someone abuses that, the remedy is a budget that grows with what a member's peers have contributed (see the weaknesses below). Every crawl request names the member who asked, every capture names the peer that fetched it, and every peer names its member, so both numbers are there to compare. *(Decided: no budget for now.)*

## Weaknesses accepted on purpose

Named, and not built against until they are seen. *(Decided)*

| Weakness | What we would do if it is misused |
|---|---|
| A peer can report a page it never saw. | Fetch a share of pages twice, with a second peer chosen at random from another member's. |
| Rate limits protect a site, not a server. Many small sites on one shared server each get their own limit. | Limit per server address as well. |
| A librarian can lie: hold work back while reporting progress, or hand out work faster than the site's limit. It cannot forge a crawl request, a capture or a removal, because each is signed by someone else. | Have the standbys compare a sample of the catalogue with what the holders have. Until then a lie shows in `captures`, to whoever looks, and an admin removes the librarian's member. |
| A peer's bandwidth offer is its own word, and nobody checks it. A member can claim more than they have, to keep more sites' catalogues. | Check what peers deliver against what they offer. Until then the cap limits it, a peer that cannot keep up steps back or is replaced as stuck, and admins can see every offer in `peers`. |
| A member can aim at a site: make peer keys until one ranks among the site's first three, and keep that peer online until it is reliable. It gets one seat of three. | Rank members instead of peers, by a fingerprint of the site name and the admin's signature on the member id, which nobody can know in advance. |
| Peers that share a network address, such as a member's machines at home or many members behind one university or provider address, each keep one visitor's pace, so a site sees that address send more than one visitor would. The slowdown catches a site that shows strain. | Peers at one address find each other and split one allowance between them. |
| Nothing limits how much a member requests. | Give each member a budget that grows with what their peers have contributed. |
| A few members acting together can lift a site past a low site minimum. | Count only members whose peers have contributed. |
