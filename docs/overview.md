# What we want to build

Open Web Corpus (OWC) is an open-source project for a shared, queryable collection of the public web. We want people to spend more time investigating their questions and less time building the machinery to collect evidence.

This is an account of the design and its ambitions. It uses the present tense to explain how the intended network works. For what you can use today, start with the [README](../README.md) and [getting started](getting-started.md).

## Why keep the web together?

Suppose you want to compare what 5,000 companies say about AI training in their terms of service, and follow how that changes. Before you can investigate, you need a crawler, storage, parsers and somewhere to run the analysis. Another person asking a different question about those companies starts much of that work again.

Pooling our storage, connections and computing lets us collect once and ask many questions. A student, journalist or small business could work with evidence that would otherwise take an institution’s resources to gather. An AI agent can help write the queries, but it still needs evidence it can reach. OWC supplies data rather than conclusions, and depends on no model or vendor.

Preservation matters just as much as convenience. Pages change and disappear. Much of what we will want to understand about the world in ten years is on the web today; we do not yet know which questions we will ask. Keeping earlier captures gives future readers something to examine even when the original page is gone.

The ambition is that by 2036, investigating large collections of web data with an agent’s help is open to anyone, and more people reason from evidence because of it. That is a reason to build OWC, not a condition on what its members may investigate.

## A collection its members run

A network is a group of computers running OWC that share one corpus and the work of keeping it. Each computer is a peer. A member has a key of their own and can run several peers. Anyone can start a network; whoever starts it is its first owner. The project’s maintainer intends to start a main network, which new installations ask to join by default. Other networks can make different choices on the same software.

An admin approves each new member. Their peers offer storage, bandwidth and computing, and a member whose peers meet the network’s minimum can query as soon as they are approved. Both a laptop that sleeps and a server that stays online can contribute. A network is worth joining for what it holds, so whoever starts one also needs to make its collection useful.

A network can begin with one peer, holding every role and all the data. The same rules spread the work as peers join. Reliable peers are the top of a ranking by time online; new peers begin at the bottom. There are two kinds of peer, reliable and not, rather than a separate class of permanent servers.

### Collecting and keeping pages

A member requests a crawl of an address pattern: a whole site, a path or one page. A site is a registered domain such as `example.com`, including the hosts under it. Requests can include a page limit, a starting address or a file of patterns. A crawl follows matching links and captures each matching page once. Pages no matching page links to will be missed, and some sites have no practical end. The network also sets a ceiling on a crawl.

A request is scheduled immediately, sharing capacity with other requests and the site’s rate limits. That does not promise an immediate result. There is no repeating schedule: request another crawl to add another observation. History begins with the first capture and grows only when someone asks again.

OWC keeps text responses such as HTML, JSON and CSV, together with when and how they were fetched. It reads what the server sends, so a page assembled by JavaScript may be nearly empty. Browser rendering is planned. Logins and paywalls are outside the scope, and bot blockers are never bypassed: the response is kept, and recognised blockers receive a `blocked` flag.

Fixed parsers turn captures into tables: HTML nodes in `dom`, links in `links`, and rows in `json` and `csv`, including JSON embedded in HTML. `documents` exposes the whole text of every kept response even when no parser understands its format. The same input produces the same rows on every peer that finishes parsing it. No AI makes or changes those rows.

Captures are never rewritten. Outside datasets, annotations and query results cannot be inserted into the corpus. A page disappearing from the web does not erase its captures. When storage fills, the network stops crawling and reports what it lacks rather than dropping history to make room.

### Asking questions

Members and their agents use read-only SQL. Every member can query everything in the network, whoever requested it. Holders compute where the data sits and send back as little as possible: a count over a million pages can be one row. Rows can also be exported, within the query limits.

The default limits are half the asking peer’s offered memory, two minutes and 80 MiB of answer, with no spilling to disk. A query that reaches a limit stops and says which one, so it can be narrowed. These are starting values to revisit with measurements, not promises about how much every question needs.

Coverage, freshness, origin and removals are available in tables rather than attached to every answer. `hosts` and `pages` describe coverage, `captures` records observations and their fetching peers, `crawl_requests` describes requested work, and `removals` and `removed_captures` record removals. Zero rows describes this corpus, not everything on the web. The reader needs to check what was collected before drawing a conclusion about what was absent.

Queries naming particular sites are faster and less likely to fail. A whole-corpus query must reach every part it needs. If no holder of a needed part, or no librarian of a needed shelf, can be reached, the query fails and names what was missing. It does not present an incomplete answer as complete. Reads can fall back to a standby librarian; a brand-new site may be absent from that standby’s catalogue until it catches up. Captures and parsed rows also become visible at different moments while a crawl runs. The [query design](architecture/queries.md) explains these limits on freshness.

OWC aims for analytical answers in seconds to minutes, rather than instant keyword search. Following links repeatedly across the whole corpus and ranking every page are background work for later.

## What members agree to share

The network shares data and work by default. Every member helps with every kind of work, including fetching; there is no membership that only consumes answers. Owners set the network’s capabilities, minimum contributions and rate limits. There is no crawl-request budget in the design: a budget tied to contributions is a possible response if abuse appears.

Each peer has a **site minimum**: how many distinct members must have requested a site before it fetches and keeps that site. The default is zero, meaning every site. This is a threshold, not a hand-picked list. A member’s own peers always fetch and keep their own requests regardless of the threshold. Keeping a catalogue is outside this control: it holds addresses, not pages. Few willing peers mean slower crawling and fewer copies. Several members acting together can get a site past a low minimum.

Peers connect directly. Other peers see your peer’s internet address and the member id it belongs to. A peer behind a home router is made reachable where the router allows it, and otherwise keeps lines open to reachable peers. Sites see the address of the peer doing the fetching; a block or challenge can affect ordinary browsing on that connection too.

Crawl requests are public within the network under the requesting member’s id. Queries are signed with that key and go to the librarians and holders needed to answer them. Those peers see the part they answer, the member id and the asking peer’s address. Queries are not recorded in a shared table for everyone else to read. Direct connections provide no anonymity from the peers you contact.

Read [running a peer](running-a-peer.md) before choosing what to offer and which network to join.

## Public pages and network policy

OWC collects text people can read without logging in or paying. Public availability defines the software’s scope; it does not grant permission to crawl a particular site. People disagree about how public pages should be collected. Each network’s owners decide whether to honour `robots.txt`. Rate limits apply to every network. A site owner’s request does not itself halt the crawler; the network’s admins decide how to respond.

The program has no list of forbidden content and does not judge the purpose of a query or the conclusions drawn from it. A capture records what a site said at a moment, not whether it was true. Members need to judge their sources and decide whether a network’s choices suit them.

Only admins remove content. One admin can act alone and immediately; members do not flag or vote on removals. The removal, its reason and the admin’s member id remain public. Admins also approve and remove members and appoint other admins. Owners can change network settings, take away an admin role, appoint owners and restart the reliable-peer list when it can no longer change. An admin cannot remove another admin or an owner. An owner can only step down, and at least one owner must remain.

An admin can make a bad decision. Owners can remove the admin role, but the final recourse for someone who disagrees with the network’s owners is to leave and, if they wish, start another network. The software cannot settle different countries’ laws or remove the consequences of joining a network. Its operators and members have to consider those themselves.

OWC is released under the MIT licence. People can leave, run another network or build a product or business on the code. There is no token, blockchain or requirement that everyone belong to one global archive.

## The tradeoffs behind the design

Coordinating crawling is a safety problem: a network split must not let two groups both spend a site’s full rate allowance. Sites share shelves, each coordinated by up to three librarian peers. Raft keeps their catalogues in step. Acting on a change requires a quorum to have written it: two of three, both of two, or the one of one. Reads need only one librarian. With too few librarians reachable, new work waits even when some data remains readable. A later fixed list can replace lost librarians; losing their newest catalogue changes can cause work to repeat. Details live in the [crawling design](architecture/crawling.md).

Data availability has a similar cost. The network aims for three copies, configurable by its owners, and places surviving copies on reliable peers. It permits fewer when too few peers are willing to hold a site. With one willing peer there is one copy, and leaving with it takes that data out of the network. Replacement copies help with ordinary departures; they cannot recover the only lost copy. The [storage design](architecture/storage.md) describes these choices.

Trust is another limit. A dishonest peer can invent a capture, return a false count or overstate its resources. A dishonest librarian can disrupt crawling and lose catalogue state, though it cannot forge another member’s signed request, capture or removal. Approving members limits who enters, but does not prove their honesty. The design names possible remedies and waits for observed problems before building them. Those remedies are not protections members have now.

Crawl latency, useful contribution levels and tolerable query costs need measurements from real use. Small networks must remain useful on their own: the work through stage N1b can run on the maintainer’s machines and still be worth keeping if development stops there. Progress belongs in the [milestones](https://github.com/ekkuleivonen/open-web-corpus/milestones), while the [architecture](architecture/README.md) and [decisions](decisions/README.md) record how the design works and why.

## What we can learn from others

| Project | What it teaches us |
|---|---|
| Common Crawl | Public web data is useful to many people. Querying page content still takes substantial engineering, and one organisation chooses the crawl. |
| Internet Archive | Preserving the web matters, and brings legal pressure on the organisation doing it. |
| ArchiveTeam Warrior | Volunteers can share fetching when the work and coordination are clear, even with central storage. |
| YaCy | Decentralisation needs a useful service that people want to use. |
| Federated social networks | Communities can make different choices on shared software, and people can move between them. |

Success means people use the technology, in one network or many. We can assess its usefulness through coverage—sites, pages, history and freshness—and truthfulness: keeping what the server sent, identifying who observed it, producing repeatable tables and answering queries correctly. A network nobody uses will not build the corpus we hope to preserve.
