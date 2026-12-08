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

Everything else is a command as well: changing what your peer offers, flagging content, changing how you vote.

### What the network does

- **It crawls.** A crawl starts from a page and follows the links that match its pattern, up to its limit, capturing each page once. A page that no matching page links to is not found. Nothing repeats on a timer: a new crawl takes a new crawl request. The work is spread across all members' peers. Every peer fetches. Two limits protect each site: one for a single peer, and one for the whole network.
- **It stores.** Each peer keeps what the server sent, the time, and how the request was made. Only text is kept: HTML, CSV, JSON and the like. Copies are spread over several peers, and the ones that must survive sit on peers that are reliably online, so the data outlives laptops that come and go. Nothing is dropped to make room. When the network is full it stops crawling and says what it is short of, which is the cue for its members to grow it.
- **It makes tables.** Fixed, repeatable parsers turn each response into rows. An HTML page becomes one row per node (`dom`) and one per link (`links`). JSON and CSV responses get tables of their own, and any other text is kept whole in `unparsed`. The same input always gives the same rows. No AI is involved.
- **It answers.** A query runs on the peers that hold the data, so a count over a million pages comes back as one row. You can export rows too, in bulk. Only very large exports are refused: the network is there to compute what you need. A query about named sites is the fastest and the least likely to fail. If some data it needs cannot be reached, the query fails and says what was missing, instead of returning part of an answer.

### What you get back

Rows, and nothing you did not ask for. If you want to know how complete or how fresh the data is, who captured a page, or how a vote went, you ask in SQL. All of that is in tables: `hosts` and `pages` for coverage, `captures` for every fetch and which peer made it, `crawl_requests` for crawls in progress, and `flags`, `principles`, `votes` and `removed_captures` for removals.

Zero rows describes the corpus, not the web. Checking coverage is one query away, and it is the reader's job to ask.

### Limits at the start

1. History begins when a site is first crawled, and grows only as often as members request it again.
2. Pages are read as the server sends them, so a page that a browser assembles with JavaScript may arrive nearly empty. Browser rendering is planned.
3. A "prove you are human" page sent as a normal page counts as captured. Getting past such blocks is planned.
4. Every crawl request is queued with all the others. It is scheduled at once, and how soon it comes back depends on how busy the network is. How long that takes is something the first networks will teach us.

## 4. Who it is for

Researchers, journalists, analysts and developers who need web evidence, and the AI agents working for them. Beyond that the project has no view on who uses it or why.

The typical member joins a network that already holds what they need, and starts with a query. Today that person would use a hosted scraper, an archiving tool, or a script and a local database, and would spend most of their effort collecting.

A network is worth joining for what it holds, and filling it is the job of whoever starts it. The first network grows in steps: machines in one lab, then machines in several places far apart, then developers who run their own peers, then universities.

## 5. Eight commitments

**1. Evidence for everyone.** Being able to investigate the world with large-scale data should not depend on wealth or connections. Within a network, everything captured is shared and every member can query all of it.

**2. If a person can see it, code can fetch it.** The public web is whatever a person can see without logging in or paying. OWC never logs in and never pays. A site owner's request to stop has no effect. Whether robots.txt is honoured is each network's choice, and the main network does not honour it. The one duty to a site is not to overload it, and no setting turns the rate limits off.

**3. Only the web, as it was.** The only way into a corpus is observing the web. Nobody can add outside datasets, AI-generated claims or annotations, and nothing is stored back from query results. A capture is never rewritten, and a page vanishing from the web removes nothing. Tables are made by fixed rules, never by AI.

**4. Observation, not judgment.** A capture is evidence of what a site said at a moment. It is not a claim that what the site said is true. Nobody judges what members ask, or what they do with the answers.

**5. SQL in, results out.** A query returns what it asked for. Coverage, origin and votes are all there to be queried, and nothing is hidden. But nothing is attached that the member did not ask for.

**6. In or out.** A network has one set of rules and capabilities, set by its admins: whether robots.txt is honoured, what the rate limits are, what each peer must contribute. A member does all of it, including fetching, or does not join. Data and work are shared without anyone asking. A member whose peers offer the minimum can query as soon as they are approved. There is no limit on crawl requests yet. One tied to what your peers give comes when someone abuses that. A laptop that sleeps and a server that never does are both welcome.

**7. Policy belongs to each network, not to the program.** The software carries no legal or moral rules. What leaves a corpus is decided in one place only: any member can flag content under one of the network's claims, each member's published principles decide their vote automatically, each member has one vote however many computers they run, and the majority decides. Because votes are computed, a flag acts at once. No committee and no AI stands above that. A network's admins do not rule on content either, but they approve and remove members and write the claims and starting principles, and so can tip votes. The check on that is leaving. Whoever starts a network is its first admin and can hand the role to others.

**8. Free to leave, free to build.** The software is open source. Anyone may leave a network, start another, or build a product or a business on the code. It is published under the MIT licence. If a network turns into something you cannot stand behind, you leave and start one with people you trust. Success is that the technology is used, in one network or in many.

## 6. What Open Web Corpus is not

- **Not a fact-checker.** It records what the web said.
- **Not a search engine.** It answers analytical questions, aiming for seconds to minutes, not instant keyword lookups. A query that would move too much data stops and says so.
- **Not an AI product.** It depends on no model or vendor.
- **Not a cryptocurrency.** No tokens, no blockchain.
- **Not a way past logins or paywalls.**
- **Not a private scraper.** You can request single pages, but what you capture is shared with the network.
- **Not a moderator.** The program holds no list of forbidden content. Each network's members decide.
- **Not one global archive.** It is a technology for many networks. If they all fit into one, even better.

## 7. The hard parts, and our position

| Hard part | Our position |
|---|---|
| **Many machines, one polite crawler.** Peers in many homes crawl the same site at once. | Each site has a few bookkeeper peers, one active and the others standing by, that keep its to-do list and hand out the work at the network's rate. The active one must be able to reach another, so a network split in two cannot double a site's load. This is built first, at home, because nothing else matters if it fails. |
| **Data that outlives its peers.** Volunteers come and go. | Each piece is kept on several peers. The copies that must survive sit on reliable peers and are replaced when one is lost. There are two kinds of peer, reliable and not, and no others. |
| **One query, many machines.** A one-row answer about a million pages must not need a million pages. | The peers that hold the data compute, and send back as little as they can. Bulk export works, and only very large exports are refused. |
| **Latency.** Every crawl request is scheduled at once, but shares capacity and each site's rate limit with everyone else's. | Measured in the first network. The maintainer decides what is bearable. |
| **Crawling "all" of a site.** Some sites never end, and some are enormous. | Crawl requests carry a pattern and an optional limit, and the network sets a ceiling. `hosts` shows what has been found and captured, not a share of the real site. |
| **Connecting peers.** Hiding peers' addresses from each other needs middlemen, and middlemen become bottlenecks. | Peers connect directly and see each other's network addresses, and we say so. What a member asks for and how they vote is public under an id of their own, which nobody can tie to their peers, and it travels through two other peers. A peer at home is made callable where its router allows, and otherwise keeps a line open to peers that are. |
| **Whose connection fetches.** A site sees the internet address of whoever fetched. | Every member fetches. A site may block that address or challenge it, which also affects ordinary browsing from the same connection. Joining a network means accepting what it does. Someone who houses a machine for the maintainer is told what it does, and agrees. |
| **What should not be kept, and what should.** Prevention is impossible at scale, and claims are taken as stated. | Admins and members flag content. Each member's published principles decide their vote, so nobody has to look at it, and members whose peers are asleep count too. A flag acts at once: under a claim most members are for, one member can remove a page or a whole host for good. That is accepted. The brakes are the claims and defaults admins choose, and removing members who misuse flags. The page's address, the claim and the flagger's member id stay public in `flags`. Flags may later have to carry proof. |
| **A majority can be wrong.** | Accepted. The check is leaving. |
| **Cheating.** Invented members can win votes. A flag can rest on a false claim. A peer can report a page it never saw, return a false count, or claim storage it does not give. | Accepted until it is seen. Each has a named remedy that is not built. Networks whose admins approve each member are far less exposed. |
| **Different laws in different countries.** | Each network's admins answer for the network, and each member for joining it. There is no partial membership. |
| **One maintainer.** | Everything up to stage N2 runs on the maintainer's own machines, and is worth having if the work stops there. |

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
