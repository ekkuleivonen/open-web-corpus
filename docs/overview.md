# Open Web Corpus: Overview and Vision

*See also the [architecture](architecture/README.md), the [schema](schema.md), the [decisions](decisions/README.md), the [glossary](glossary.md) and a [mock terminal session](mock-session.md). Project site: openwebcorpus.org.*

## 1. What Open Web Corpus is

Open Web Corpus (OWC) is planned open-source software for networks that hold the public web as data.

Think of it as the analytical layer of the web we already know: a second form of the public web, made for queries instead of browsing. The web gives people pages to read, one at a time. OWC gives people and AI agents the same pages as tables, with their history, so they can skip collecting the data and go straight to making sense of it.

A network is the computers running OWC that share one corpus and all the work of keeping it. Anyone can start one. The project's maintainer will start the first, and a new installation asks to join it by default.

None of this is built yet. From here on it uses the present tense.

## 2. Why it should exist

Answering a question like "what do the terms of service of these 5,000 companies say about AI training, and how does that change from here on?" needs a crawler, a place to keep what it collects, and compute to analyze it. Large companies and institutions have these. A student, a local journalist or a small business usually does not.

AI agents have removed one barrier: a person no longer needs to write code to investigate data. But an agent is only as good as the evidence it can reach, and large-scale web evidence is still hard to reach.

The aim is that by 2036, large-scale web data is something anyone can investigate with an agent's help, and that people reason from evidence more often because of it.

OWC is the evidence layer of that future. It never tells you what to conclude.

There is a second reason, and it is an attitude. If a person may open a page in a browser, their code may open it too. The early internet worked that way, and OWC is built to feel like it.

## 3. How it works

### What a member does

1. **Install and join.** You install OWC and it asks to join the main network, unless you point it elsewhere. Your computer, now a *peer*, offers storage, bandwidth and computing, starting from sensible defaults. An admin of the network approves the access request, and `owc status` tells you when. You are then a *member*, with a key of your own, and can add more computers later.
2. **Query.** You write SQL at a command line and get rows back. An AI agent does the same. Most people start by looking at what the network holds:

```sql
-- every host in the corpus: its site, how much of it, and how fresh
SELECT site, host, pages, captures, last_observed_at
FROM hosts
ORDER BY pages DESC;
```

Then they ask their question:

```sql
-- every second-level heading on one site, in its latest version
SELECT p.url, p.observed_at, d.text
FROM dom d
JOIN pages p USING (capture_id)
WHERE p.site = 'example.com' AND d.name = 'h2';
```

3. **Ask for a site that is missing or stale.** A *site* is a registered domain, such as `example.com`, with every host under it. You ask for a crawl of an address pattern, such as `*.example.com/*` for the whole site, `en.wikipedia.org/wiki/*` for one part, or a single address, with a limit on the number of pages if you like. A file of patterns works too. The network schedules it at once. To have it crawled again later, you request it again.

Everything else is a command as well, such as changing what your peer offers and which sites it works on.

### What the network does

- **It crawls.** A crawl starts from a page and follows the links that match its pattern, up to its limit, capturing each page once. A page that no matching page links to is not found. Nothing repeats on a timer: a new crawl takes a new crawl request. The work is spread across all members' peers. Every peer fetches. Two limits protect each site: one for a single peer, and one for the whole network.
- **It stores.** Each peer keeps what the server sent, the time, and how the request was made. Only text is kept: HTML, CSV, JSON and the like. Copies are spread over several peers, and the ones that must survive sit on peers that are reliably online, so the data outlives laptops that come and go. Nothing is dropped to make room. When the network is full it stops crawling and says what it is short of, which is the cue for its members to grow it.
- **It makes tables.** Fixed, repeatable parsers turn each response into rows. An HTML page becomes one row per node (`dom`) and one per link (`links`). JSON and CSV responses get tables of their own, and so does the JSON inside a page. The whole text of every kept response is in `documents`, whether or not a parser reads it. The same input always gives the same rows, on any peer that finishes reading it. No AI is involved.
- **It answers.** A query runs on the peers that hold the data, so a count over a million pages comes back as one row. You can export rows too, in bulk. Only very large exports are refused: the network is there to compute what you need. A query about named sites is the fastest and the least likely to fail. If some data it needs cannot be reached, the query fails and says what was missing, instead of returning part of an answer.

### What you get back

Rows, and nothing you did not ask for. If you want to know how complete or how fresh the data is, who captured a page, or what was removed, you ask in SQL. All of that is in tables: `hosts` and `pages` for coverage, `captures` for every fetch and which peer made it, `crawl_requests` for crawls in progress, and `removals` and `removed_captures` for what was removed.

Zero rows describes the corpus, not the web. Checking coverage is one query away, and it is the reader's job to ask.

### Limits at the start

1. History begins when a site is first crawled, and grows only as often as members request it again.
2. Pages are read as the server sends them, so a page that a browser assembles with JavaScript may arrive nearly empty. Browser rendering is planned.
3. A page behind a bot blocker, such as a "prove you are human" check, is captured as it came back and is never got past. The flagger flags it `blocked` (decision 59).
4. Every crawl request is queued with all the others. It is scheduled at once, and how soon it comes back depends on how busy the network is. How long that takes is something the first networks will teach us.

## 4. Who it is for

Researchers, journalists, analysts and developers who need web evidence, and the AI agents working for them. Beyond that the project has no view on who uses it or why.

The typical member joins a network that already holds what they need, and starts with a query. Today that person would use a hosted scraper, an archiving tool, or a script and a local database, and would spend most of their effort collecting.

A network is worth joining for what it holds, and filling it is the job of whoever starts it. The first network grows in steps: machines in one lab, then friends and developers invited a few at a time, each running their own peers, then universities.

## 5. Eight commitments

**1. Evidence for everyone.** Being able to investigate the world with large-scale data should not depend on wealth or connections. Within a network, everything captured is shared and every member can query all of it.

**2. If a person can see it, code can fetch it.** The public web is whatever a person can see without logging in or paying. OWC never logs in and never pays. A site owner's request to stop has no effect. Whether robots.txt is honoured is each network's choice, and the main network does not honour it. The one duty to a site is not to overload it, and no setting turns the rate limits off.

**3. Only the web, as it was.** The only way into a corpus is observing the web. Nobody can add outside datasets, AI-generated claims or annotations, and nothing is stored back from query results. A capture is never rewritten, and a page vanishing from the web removes nothing. Tables are made by fixed rules, never by AI.

**4. Observation, not judgment.** A capture is evidence of what a site said at a moment. It is not a claim that what the site said is true. Nobody judges what members ask, or what they do with the answers.

**5. SQL in, results out.** A query returns what it asked for. Coverage, origin and removals are all there to be queried, and nothing is hidden. But nothing is attached that the member did not ask for.

**6. In or out.** A network has one set of rules and capabilities, set by its owners: whether robots.txt is honoured, what the rate limits are, what each peer must contribute. A member does every kind of work it asks, including fetching, or does not join. The one choice a member has is which sites their own computers work on: how many members must have asked for a site, which by default means every site. Data and work are shared without anyone asking. A member whose peers offer the minimum can query as soon as they are approved. There is no limit on crawl requests yet. One tied to what your peers give comes when someone abuses that. A laptop that sleeps and a server that never does are both welcome.

**7. Policy belongs to each network, not to the program.** The software carries no legal or moral rules, and no list of forbidden content. What leaves a corpus is decided in one place only: the network's admins. An admin removes content alone and at once, and every removal is public under their member id. Members do not flag or vote. A member who wants a say works toward becoming an admin, and admins make the reliable ones admins. No AI is involved. The check on a network's admins is leaving. Whoever starts a network is its first owner. Only an owner can take the admin role away, and an owner can only step down.

**8. Free to leave, free to build.** The software is open source. Anyone may leave a network, start another, or build a product or a business on the code. It is published under the MIT licence. If a network turns into something you cannot stand behind, you leave and start one with people you trust. Success is that the technology is used, in one network or in many.

## 6. What Open Web Corpus is not

- **Not a fact-checker.** It records what the web said.
- **Not a search engine.** It answers analytical questions, aiming for seconds to minutes, not instant keyword lookups. A query that would move too much data stops and says so.
- **Not an AI product.** It depends on no model or vendor.
- **Not a cryptocurrency.** No tokens, no blockchain.
- **Not a way past logins or paywalls.**
- **Not a private scraper.** You can request single pages, but what you capture is shared with the network.
- **Not a moderator.** The program holds no list of forbidden content. Each network's admins decide.
- **Not one global archive.** It is a technology for many networks. If they all fit into one, even better.

## 7. The hard parts, and our position

| Hard part | Our position |
|---|---|
| **Many machines, one polite crawler.** Peers in many homes crawl the same site at once. | Sites share shelves, and each shelf has three librarian peers, one active and the others standing by, that keep each site's to-do list and hand out the work at the network's rate. The active one acts only once another has written the change down, so a network split in two cannot double a site's load. This is built first, at home, because nothing else matters if it fails. |
| **Data that outlives its peers.** Volunteers come and go. | Each piece is kept on several peers. The copies that must survive sit on reliable peers and are replaced when one is lost. There are two kinds of peer, reliable and not, and no others. |
| **One query, many machines.** A one-row answer about a million pages must not need a million pages. | The peers that hold the data compute, and send back as little as they can. Bulk export works, and only very large exports are refused. |
| **Latency.** Every crawl request is scheduled at once, but shares capacity and each site's rate limit with everyone else's. | Measured in the first network. The maintainer decides what is bearable. |
| **Crawling "all" of a site.** Some sites never end, and some are enormous. | Crawl requests carry a pattern and an optional limit, and the network sets a ceiling. `hosts` shows what has been found and captured, not a share of the real site. |
| **Connecting peers.** Hiding peers' addresses from each other needs middlemen, and middlemen become bottlenecks. | Peers connect directly and see each other's network addresses, and we say so. A member has one id, and their peers show it, so inside a network a member and their network address are known together. A peer at home is made callable where its router allows, and otherwise keeps a line open to peers that are. |
| **Whose connection fetches.** A site sees the internet address of whoever fetched. | Every member fetches. A site may block that address or challenge it, which also affects ordinary browsing from the same connection. Joining a network means accepting what it does. What a member can set is which sites their own computers work on. |
| **What should not be kept, and what should.** Prevention is impossible at scale. | Any member can ask for any site, and no list says which may be crawled. Each member sets which sites their own computers fetch and keep: how many members must have asked for a site. Only admins remove content, each alone and at once. What was removed, by which admin and why, stays public in `removals`. |
| **An admin can be wrong.** | Accepted. An owner can take the admin role away, and the check on the whole network is leaving. |
| **Cheating.** A peer can report a page it never saw, return a false count, or claim storage it does not give. A few members together can make a site look more wanted than it is. | Accepted until it is seen. Each has a named remedy that is not built. Admins approving each member keeps this small. |
| **Different laws in different countries.** | Each network's admins answer for the network, and each member for joining it. There is no partial membership. |
| **One maintainer.** | Everything up to stage N1b runs on the maintainer's own machines, and is worth having if the work stops there. |

## 8. What others have already taught us

| Project | Lesson for OWC |
|---|---|
| Common Crawl (free public crawls, queryable index) | Open web data is widely used. But one organization decides what is crawled, and querying page content takes heavy data engineering. |
| Internet Archive (preserves and replays the web) | Preservation brings real legal pressure, and one organization carries all of it. |
| ArchiveTeam Warrior (volunteers crawl, storage is central) | Volunteer fetching works when rules and coordination are clear. |
| YaCy (peer-to-peer search engine) | Being decentralized is not enough. People must get something they want from it. |
| Federated social networks | Many communities with their own rules, on shared software, can work. People move when they disagree. |

## 9. How we will know it is working

Success is that the technology is used, in one network or in many. How well it is used shows in two things.

**Coverage**: how many sites and pages a network holds, how completely, how far back and how fresh.

**Truthfulness**: what the server sent is kept, every capture names who observed it, the same input gives the same tables, and query answers are correct.

Failure is simple: nobody uses it, and there is no corpus.
