# Open Web Corpus: Roadmap

*Status: design stage. Read the [overview](overview.md) for the idea and the [architecture](architecture.md) for the design. Part numbers refer to the parts list in the architecture, section 8. Terms are defined in the [glossary](glossary.md).*

## 1. The plan in brief

Nothing is built yet. This is the plan.

There is one product: a network that holds the public web as queryable data. A network begins as a single peer and grows by taking in others. The single peer is a building step, not a product.

The hard part is the distributed layer: many peers crawling one site without overloading it, spreading data so that it survives peers leaving, and answering one query from many machines. Sites that serve ordinary HTML over plain HTTP are enough to build and prove all of it. So the plan gets to several peers as fast as it can, in one lab, and leaves browser rendering and bot blockers for later.

```mermaid
flowchart LR
    S1[S1 One peer crawls a site] --> S2[S2 Tables and SQL] --> N1a[N1a Crawling and storing in the lab] --> N1b[N1b Querying in the lab] --> N2[N2 Across distance] --> N3[N3 First members] --> N4[N4 Open networks] --> N5[N5 Scale]
    N2 -.-> SX[SX Browser rendering and blocked pages]
```

Every stage ends in an exit test, and the next starts when it passes. The tests are about whether the thing works. None is a permission to be obtained from someone. No dates are given: a stage takes as long as its test takes to pass.

| Stage | Who is on the network |
|---|---|
| S1, S2 | One peer |
| N1a, N1b | Several machines in one lab, all run by the maintainer: virtual machines first, then ordinary computers that sleep and move |
| N2 | Machines the maintainer runs in several places, far apart |
| N3 | Developers, then university groups, running their own peers |
| N4 | Anyone, and networks other people start |

One person can carry the plan to N2. N3 means supporting members while building, and needs a second maintainer.

## 2. Building a peer

### S1. One peer crawls a site

**Goal:** given a site, fetch the pages it links to without harming it, and keep exactly what came back.

- A test server that imitates slow, broken and hostile sites, and a set of saved pages. *(Part 1)*
- Fetcher: public addresses only, a rate limit per site with back-off, size and time limits, text responses only. *(Part 2)*
- The crawl: start where the architecture, section 5.1, says (the front page, the pattern's fixed part, or the page named with `--from`), follow only links that match the pattern, capture each page once per round, stop when nothing is left or the limit is reached. A new request starts a new round. Rules for addresses that differ only trivially. *(Part 3)*
- Store, capture records, peer key and signing. The capture record gets its first version at the end of this stage, with room to grow. *(Parts 4, 5)*
- Publish the code under the MIT licence.

**Exit test:**
- The peer crawls a test host of 100,000 pages to the end. Every address has an outcome, no address is fetched twice in the round, and stored text matches its fingerprints.
- A test host with a link trap (a calendar that goes on for ever) ends at the cap, and says so.
- When the test server slows down, the fetcher backs off. No request reaches a private address, including through redirects.
- The peer crawls several real hosts, and the logs confirm that none saw more than the rate limit.
- Killing the program at random moments loses no recorded capture, and the round carries on where it stopped.

### S2. Tables and SQL

**Goal:** the crawl becomes tables, and SQL goes in and rows come out.

- Deterministic parser to element and link rows. *(Part 6)*
- SQL engine with `hosts`, `pages`, `captures`, `elements`, `links`. *(Part 7)*
- Command line: run SQL, request a site, change settings. *(Part 8)*
- Start crawling the sites the main network will be about, so that history has built up by the time anyone joins. In N1a this peer becomes the first peer of the main network, and what it captured becomes the start of the corpus.

**Exit test:**
- Parsing the same text on three operating systems gives identical tables, and every saved page rebuilds to the same tree of elements and text from its rows.
- A set of test queries returns the same answers as a reference database on the same data.
- "Which hosts do we have, how many pages of each, and how fresh?" is one query on `hosts`. "Which pages of this host failed or are still pending?" is one query on `pages`.
- We measure and record storage per page, pages parsed per second, and query time on a million captures.
- The maintainer answers a real question of their own from the corpus.

## 3. Growing the network

### N1a. Crawling and storing in the lab

**Goal:** several peers crawl and store as one. This is the stage that decides whether the idea works.

Everything runs on machines the maintainer controls, in one lab: first virtual machines, which are cheap to break and rebuild, then ordinary computers that sleep and move.

- Connection between peers. The three candidate ways to connect (relays, direct, routed through several peers) are benchmarked in the lab first, and one is chosen. *(Part 9)*
- The network record, the member list and membership passes, with the maintainer's machines admitted directly. Shared state lives on the reliable peers and is fetched by the others when needed. *(Part 10)*
- Requests, bookkeepers, the frontier and leases, per site, so that every peer takes a share of the crawl. Work a peer fails to do goes to another. *(Part 11)*
- The two rate limits: per peer per site, and per network per site. *(Part 12)*
- Parts and segments: how big a part is and how one is split as a site grows, one sealing peer per part, copies on several peers, and placing them again when a peer is gone. *(Part 13)*
- The tables `members`, `peers` and `requests`, and each peer's announced resources and limits. *(Parts 15, 16)*

**Exit test:**
- **A round from one address.** A request starts with a single page, and the rest of the site is found from the links peers bring back.
- **Fetch when needed.** A laptop that holds only its pass and the admins' keys can join and crawl, fetching what it needs from the reliable peers. A peer without a valid pass, or on the removed list, is refused.
- **One corpus.** A site requested on one peer is crawled by all of them, and hosts under it that are linked to are crawled too. Requesting it again starts a second round, and both rounds are kept. A request with a pattern and a limit stays inside both, a pattern with no `*` fetches one page, and a starting page outside the pattern is not kept. In this stage that is checked on the peers that hold the data. Querying it across the network comes in N1b.
- **Not harming a site.** A test site crawled by all peers never sees more than the network's rate, including while a bookkeeper is replaced and while the network is split in two: the side without a quorum of the site's bookkeepers stops crawling it. No single peer exceeds its own rate. Adding peers speeds up one site until the network's rate is reached, and not beyond. When the site's response time jumps, all peers slow down. When one peer gets "too many requests", only that peer slows down.
- **A complete round.** A site crawled by ten peers ends with one capture of every page, the same as when one peer crawls it, including when peers vanish in the middle of a lease.
- **Many sites at once.** Several sites are crawled in parallel. A site requested by more members gets more of the capacity, no site goes past its rate limit, and no requested site is left waiting while capacity is free.
- **Losing peers.** With a third of the peers switched off at any time and some deleted for good, every segment is still readable after four weeks, and rounds still finish. We measure how long to wait before replacing a missing copy, and no data is lost while finding out.
- **Identical copies.** Every copy of a segment has the same fingerprint, whichever holders were awake when its captures arrived. A capture returned under an expired lease is refused. A peer that vanishes between storing its captures and returning its links does not leave the round incomplete.
- **Storing less.** Copies carry only text and their holders rebuild the same rows. A page crawled twice without changing is stored once.
- **Connecting.** After a peer holding 100 GB is deleted, its segments are copied again within a stated time, and we record what each candidate way of connecting carried and how fast.
- **Full.** When storage runs out, new rounds wait and running rounds pause with their work kept, nothing is dropped, and the space kept for re-copying is still free. Adding a peer lets rounds carry on.
- **Reliable roles.** Bookkeeping, the shared state, relaying and the always-reachable copy sit on peers that are online nearly all the time. A peer that starts going offline loses those roles without anyone acting, and no peer holds more data than its computing can handle.
- **Uneven machines.** A laptop that sleeps for a week catches up, and its unfinished leases went to others meanwhile.

### N1b. Querying in the lab

**Goal:** one query answered from many machines.

- Queries answered by the peers that hold the data, which send back aggregates, summaries and shortlists. Site summaries on the reliable peers, including which sites each host links to. *(Part 14)*

**Exit test:**
- **Queries.** A count over a site held by other peers equals the count on one machine holding everything, and moves a small fraction of the bytes. Rows exist as soon as a segment is sealed, with no parsing at query time. With one holder of a segment switched off, another answers. With all of them off, the query fails loudly and names what it could not reach. Any one reliable peer answers `hosts` for the whole network, and a running round's progress comes from its bookkeepers. A laptop holding only its pass can run all of these.
- **Work stays with the data.** A top-10 query, a grouped count and a page's change since the last round each move only small partial results over the network, and we measure how much. A join between two sites sends a key filter first and moves only matching rows. A query that would bring more than its limit to the asking peer stops as soon as that is known, and says at least how much it needed.
- **Links between sites.** "Which sites link to example.com, and how much" is one query on `hosts`, answered in seconds.
- **Latency.** We measure how long a new capture takes to become queryable on another peer, and how long common queries take. The maintainer decides whether that is bearable.

### N2. Across distance

**Goal:** the same network with its machines far apart.

Everything is built and tested in the lab first, relays included, because that is where it is easiest to develop and to break. Moving machines to other places tests one thing: what added latency and less reliable connections do to it. *(Decided)*

**Before it starts:** whoever houses a machine has been told what it fetches and stores, and has agreed. They are not members: the maintainer runs every machine.

- Connections between places use the mode chosen in N1a.
- Slow and distant links: placement and leases that take them into account.

**Exit test:**
- Peers in at least three places, far apart, connect through ordinary home routers and pass the N1a and N1b tests again over real distance, with a shorter run in which peers come and go.
- A site sees fetches from several countries, and the network's rate still holds.

### N3. First members

**Goal:** people who are not the maintainer install it, join, contribute and query. This is the first outside verdict on the product.

**Before it starts:** the maintainer has written the network's rules and set its configuration (resource minimums and defaults, claims and default principles) from what N1 and N2 showed on real data, and has filled the network with data worth querying. Filling a network is the job of whoever starts it.

- Installers for macOS, Windows and Linux, with a notice when an update exists. The default is to request access to the main network. *(Part 18)*
- Access requests, and the `owc peers` commands for admins: approve, remove, make admin. *(Part 19)*
- Claims, principles, flags, votes and removal by vote, with `flags`, `votes`, `principles` and `removed_captures` as tables. *(Part 17)*

Members are found personally: developers first, then university research groups, perhaps with a small machine the maintainer sends them.

**Exit test:**
- **Worth joining.** Five members other than the maintainer each answer a real question of their own from the corpus. At least three query it again, unprompted, in the four weeks after. If fewer do, we find out why before going on.
- **Joining.** A new person goes from download to an approved request to their first query without help, learning of the approval from `owc status`.
- **In or out.** Every member's peer crawls, stores and answers queries. A peer whose offer is below the minimum cannot query.
- **Votes.** A flag with a claim that most principles are for removes the content from every peer once more than half of the peers are for it, computed from published principles, including the principles of peers that are asleep. This happens as soon as the flag reaches the reliable peers, and a laptop holding only its pass can check the count. A flag whose claim most are against removes nothing. Every peer reaches the same result. Any vote can be inspected in SQL. After a removal the flag still shows what was removed and who requested it, and a request for a removed page or host is refused.
- **Mixed versions.** Peers one version apart still work together, and malformed messages never crash a peer.

### SX. Browser rendering and blocked pages

Planned, alongside N3 or after. Neither is needed to prove the network.

- **Step 1: browser rendering**, as a capability a network turns on for all its members. Only the finished page is kept, as text.
- **Step 2: getting past bot blockers**, the same way. Blockers keep changing, so this is ongoing work.

**Exit test:** pages that came back nearly empty over plain HTTP now yield content. A stated share of blocked pages now yield content. Every capture names how it was fetched, and the rate limits hold.

### N4. Open networks

**Goal:** networks that grow without an admin approving each person, and software that makes starting your own network ordinary.

- Handing the member list to a rule, such as "any member may admit two newcomers". *(Part 21)*
- "Start a network": write rules, pick capabilities and defaults, take requests.
- Whatever N3 showed to be too slow or too fragile at size.

**Exit test:**
- Someone other than the maintainer starts a separate network from the released software and runs it without the project's help.
- A network admits members by rule, with no person approving each one.

### N5. Scale

More networks, more members, more of the web. Work is chosen by measurement: where queries are slow, where data has too few copies, where rounds take too long. An agent interface, an app, text search, tables for CSV and JSON, and richer indexes that let queries skip parts that cannot match come by demand.

## 4. Main risks

| Risk | What we do | If that is not enough |
|---|---|---|
| The distributed layer is harder than expected | It is the first network stage, in one lab, on machines that are cheap to break. | The plan stops at N1a until it works. Nothing later makes sense without it. |
| Captures take too long to become queryable | Measured in N1b. | The maintainer decides what is bearable. A faster path for new captures is designed only if needed. |
| A complete crawl of a site is too slow or never ends | Patterns and limits on requests, and a ceiling per round, from S1. | Large sites are crawled in part, and `hosts` says how much. |
| The chosen way of connecting cannot carry the traffic | All three candidates benchmarked in N1a. | Relays on every continent, run by the project and others. |
| Many sites block crawlers or need a browser | Captured as served at first. SX is planned. | SX moves earlier. |
| The network is not worth joining | Its admins fill it before inviting people. The first members' questions in N3 are the test. | Rework before N4. |
| A member's home connection gets them into trouble | Rate limits that cannot be turned off. People who house a machine are told and agree. Joining a network means accepting what it does. | They leave. |
| Bad material enters a corpus | The network's admins and members flag it. Under a claim most peers' principles are for, it is removed as soon as the flag reaches the reliable peers. | Prevention is impossible at scale. |
| Someone misuses flags to delete good data | Accepted on purpose: one flag under a claim most peers are for removes content at once and for good. Admins remove members who misuse flags. | Flags carry proof that principles can check. Not designed yet. |
| Votes are won by invented peers, flags rest on false claims, or peers lie about what they saw or store | Accepted on purpose. The architecture, section 6, names each weakness and its remedy. | Nothing is built until it is seen. |
| Too much for one person | Every stage up to N2 is the maintainer's own machines. | The project pauses at N2 with a working network of its own. |

## 5. What is decided, and what is left

**Decided.**

1. **What it is.** The analytical layer of the public web: a second form of the web, made for queries. People and agents skip acquiring data and go straight to making sense of it.
2. **Scope.** The public web is whatever a person can see without logging in or paying. What a person may open in a browser, their code may open. Text only. A site owner's request to stop has no effect.
3. **One product, the network.** A single peer is a network of one and a starting point. A peer belongs to one network, and data stays behind when it leaves.
4. **In or out.** A network's admins set its configuration, including whether robots.txt is honoured. A member does all of it or does not join. Nobody declines to fetch.
5. **Configuration.** Claims, default principles, resource minimums and defaults are a network's configuration, found by running a network on real data.
6. **Shared by default.** Data, crawling and query computation are distributed without anyone asking. Each peer announces what it offers, and nobody queries without meeting the minimum. Laptops and always-on servers must both work.
7. **No request budget yet.** Everyone gets what the network can carry. A budget tied to what a member's peer has contributed comes when someone abuses that.
8. **The site is the unit.** A site is a registered domain. Its subdomains are crawled under it and appear in `hosts`.
9. **A request is the one way in.** A member requests an address pattern such as `*.example.com/*`, `en.wikipedia.org/wiki/*` or a single address, with an optional `--limit` and `--from`, or a file of up to 10,000 patterns. A round starts at the site's front page, the pattern's fixed part or the page named, follows links matching the pattern and captures each page once. Every request is scheduled at once, and comes back as fast as the network's load allows. There is no timer: to crawl again, request again. Many sites are crawled in parallel.
10. **Two rate limits:** per peer per site, and per network per site.
11. **Parsing happens at capture.** The fetching peer parses a page to find its links, and each holder builds the rows it stores, so copies carry only text. A page's whole history is kept together, and an unchanged page is stored once.
12. **When full, stop.** Nothing is dropped. The network says which resource is short, and its members grow it.
13. **SQL in, results out,** at a command line. Work is done where the data is, and the network sends back as little as it can. Rows can be exported in bulk, and only very large exports are refused. The tables you query are not how data is stored. Any read-only SQL. Answers are exact, with no approximate functions. Holders do not pass rows to each other in the first version. The present is reached by joining to `pages` on `capture_id`. Coverage, verification and votes are tables to query, never attached to results. A query that cannot reach data it needs fails loudly. Nothing is stored back into the network.
14. **How peers connect is benchmarked first,** in the lab: relays, direct connections and routing through several peers. Everything, relays included, is built and tested in the lab, and moving machines elsewhere tests only what latency and less reliable connections add. A relay is an ordinary peer started with `owc relay`. The project may run some on every continent, and anyone else can too. Later, a peer may choose its connection mode when joining. Sites always see the fetching peer's address.
15. **Policy is not in the program.** One layer decides what leaves a corpus: any member flags with one claim, each peer's published principles decide its vote, one peer has one vote, the majority decides. Votes are computed, so a flag acts at once: under a claim most peers are for, one flag removes the content for good. This is accepted. Claims and principles may later grow more nuanced, for instance by requiring proof with a flag.
16. **The flag is the trace.** A removed capture is deleted completely. The flag stays, with the requests behind it. Removal flags are the blacklist.
17. **Admins.** Whoever starts a network is its first admin. Admins approve requests to join and remove peers, and can share the role so the first admin can leave. They watch flags for members whose requests keep leading to removals, and may remove them. There is no email: newcomers check `owc status`, admins use `owc peers`.
18. **Accepted weaknesses** are named and not built against until they are seen.
19. **No judgment of use.** Nobody inspects queries.
20. **The default network is the main one,** started by this project. Making a network worth joining is the job of whoever starts it.
21. **Success is adoption,** in one network or many.
22. **The project** is Open Web Corpus (OWC), at openwebcorpus.org, under the MIT licence. The maintainer's voice is the strongest today and fades as contributors join.
23. **AI** has no part in the tables, the corpus or the votes. Any later AI enrichment would live outside the corpus, labelled as inferred.
24. **Fetch when needed.** Nothing is copied to every peer just in case. An ordinary peer holds its pass, the admins' keys and its share of the data. The reliable peers hold the shared state, keep each site's books and count the votes.
25. **Two kinds of peer:** reliable and not. Keeping a site's books is a chore every reliable peer does for some sites, not a third kind of peer.
26. **Bookkeepers need a quorum.** A site has three, and one hands out work only while it can reach another. If the network splits, the side with one pauses that site.

**Still open.** See the open questions in the [architecture](architecture.md), section 9.
