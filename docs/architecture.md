# Open Web Corpus: Architecture and Parts

*Status: design stage. Read the [overview](overview.md) first. Terms are defined in the [glossary](glossary.md). The settled choices are listed in [decisions](decisions.md). Stage names such as S2 or N1a are the project's [milestones](https://github.com/ekkuleivonen/open-web-corpus/milestones), which say when each part is built.*

Nothing here is built yet.

Each choice carries one of three labels:

- **Decided**: a settled choice of the project.
- **Proposed**: our current design choice. Change it if testing finds something better.
- **Open**: not yet solved. Section 9 lists these with the stage that must settle them.

Named technologies are proposed starting points, not commitments.

## 1. Design rules

1. **Raw text is the record. Tables can be rebuilt.** We keep what the server sent. Tables are computed from it by a fixed parser, so they can be thrown away and rebuilt. No AI is involved. *(Decided)*
2. **One program, and every peer is in a network.** A network can have one peer. That is how a network starts, not a product of its own. *(Decided)*
3. **In or out.** A network has one set of rules and capabilities, written by whoever starts it. A member does everything the network does, or does not join. There are no per-peer options about what kind of work to do, and no opting out of fetching. This is what keeps the rules simple. *(Decided)*
4. **Everything is shared and distributed by default.** Data, crawling and query computation are spread across the members without anyone asking. Each peer announces how much it offers, and a minimum is required. *(Decided)*
5. **SQL in, results out.** A query returns the rows it asked for and nothing else. Coverage, verification, votes and membership are all tables, there for anyone who asks. Nothing is attached to a result that the user did not ask for. *(Decided)*
6. **The program carries mechanisms. Each network carries its own policy.** Nothing about law or morals is built in. The only limits the program enforces by itself are technical. *(Decided)*
7. **Build the simplest thing each stage needs.** A mechanism that guards against a misuse nobody has seen yet is named, and not built. *(Decided)*
8. **The tables you query are not how data is stored.** The tables in section 3.2 are what members see and write SQL against. Underneath, storage is arranged for crawling, copying and answering: parts, segments, text stored once, rows rebuilt by each holder, summaries made at capture. Either side can change without the other. *(Decided)*

## 2. What a member experiences

The overview (section 3) and the [mock session](mock-session.md) show it in full. In short: install, ask to join (the main network by default), wait for an admin to approve, then query in SQL, request sites, and leave the peer running. Everything is a command at the command line, and an AI agent uses the same commands. An agent interface and an app can come later. *(Decided)*

## 3. A peer

A peer is a single program with these parts.

| Part | Job |
|---|---|
| Fetcher | Takes crawl work, requests pages within the rate limits, records every fetch, failed or not. |
| Store | Keeps sealed batches called segments: capture records, their raw text and their rows, for part of one site. |
| Parser | Turns HTML into rows as each page is captured. Fixed and versioned. |
| Tables | Rebuildable rows, in Parquet (a standard columnar file format). |
| Query engine | Runs SQL over local tables and asks other peers for the rest. Proposed: Apache DataFusion. |
| Network module | Finds peers, moves data and notes, takes and hands out work. Proposed: libp2p, an existing peer-to-peer library that also connects machines behind home routers. |
| Command line | SQL and every other action. |
| Local catalog | A small embedded database (SQLite) for settings, work in progress and notes. |

### 3.1 What is stored

| Thing | Meaning |
|---|---|
| Capture | One fetch of one address at one moment, whether it succeeded or failed. Never changed. |
| Document | The text that came back. |
| Note | A signed statement made later: a request, a flag, a change of principles, a change to the network record. Votes are computed, so they are not notes. |
| Rows | The parsed response: `dom` and `links` for HTML and XML, `json` for JSON, `csv` for CSV and TSV. Each row carries the version of the parser that made it. |

A **capture record** holds the address, the time, how it was fetched, whether it is complete or what went wrong, the request and response headers, the fingerprint and size of the document, the capture it follows from if it was a redirect, the round it was made in, and the key of the peer that observed it. The peer signs it. The record has a version number from the start, and room for later fields such as the fetch method of a rendered page, so it can grow without breaking older captures. *(Proposed)* When a capture is removed by vote, the whole record goes, and the flag keeps the trace (section 6).

**Text only.** A response is kept only if it is text: HTML, CSV, JSON, plain text and the like. Whether it is text is decided by checking the bytes. For anything else, the capture is recorded with its type and size and the body is not kept. *(Decided)*

**Complete, or an error.** A capture is complete, or it carries an error that says why not: `http_error`, `network_error`, `too_large`, `not_text`, or `refused` (a rule of the network forbade the fetch). A redirect is recorded with where it led. A site that answers with an error or a "prove you are human" page is captured exactly as served.

**Time** comes from the observing peer's clock. A peer whose operating system reports an unsynchronized clock does not crawl.

### 3.2 Tables

All tables are read-only and all are queried the same way. *(Decided: any read-only SQL, and these seven tables.)*

**The corpus.**

| Table | One row per | Columns |
|---|---|---|
| `hosts` | Host name in the corpus | `host`, `site`, `suffix`, `pages`, `captures`, `first_observed_at`, `last_observed_at`, `bytes`, `links_to` |
| `pages` | Address with at least one complete capture | `url`, `host`, `site`, `capture_id` (its latest complete capture), `observed_at`, `last_attempt_at`, `last_attempt_http_status` |
| `captures` | Fetch, failed ones included | `capture_id`, `url`, `host`, `site`, `path`, `query`, `requested_url`, `final_url`, `observed_at`, `http_status`, `is_complete`, `error`, `has_body`, `media_type`, `format`, `byte_length`, `content_sha256`, `round`, `peer` |
| `links` | Link found in an HTML page or a sitemap | `capture_id`, `node_index`, `raw_href`, `anchor_text`, `target_url`, `target_host`, `fragment` |
| `dom` | Node of an HTML or XML page: element, text, comment | `capture_id`, `node_index`, `parent_index`, `subtree_end_index`, `sibling_index`, `depth`, `kind`, `name`, `namespace`, `value`, `attributes`, `text_direct`, `text` |
| `json` | Value in a JSON response | `capture_id`, `value_index`, `parent_index`, `path`, `array_indices`, `kind`, `raw`, `string_value` |
| `csv` | Record in a CSV or TSV response | `capture_id`, `row_index`, `cells`, `raw` |

How they fit together:

- **`captures` is every fetch.** `is_complete` says the page came back whole and was read fully, and `error` says why not otherwise. Deciding by fixed rules that a response is not the real page, such as a "prove you are human" page, is open (section 9).
- **`pages` is the present.** It points at each address's latest complete capture. A failed fetch never replaces a page: `last_attempt_at` and `last_attempt_http_status` show the newest attempt, whatever came of it.
- **`links`, `dom`, `json` and `csv` are narrow.** They are keyed by `capture_id` and carry nothing else about the page. They cover every capture, so they hold history. Join `pages` for the present, or `captures` for one capture's facts.
- **`subtree_end_index`** makes "everything inside this node" a simple range of `node_index`, with no recursion. `text_direct` is a node's own text, and `text` the text of everything inside it.
- **`json` and `csv` make no guesses.** No types are inferred and no header row is assumed.
- **`links_to`** on `hosts` counts, for each other site a host's pages link to, how many links.

```sql
-- every second-level heading on one site, in its latest version
SELECT p.url, p.observed_at, d.text
FROM dom d
JOIN pages p USING (capture_id)
WHERE p.site = 'example.com' AND d.kind = 'element' AND d.name = 'h2';
```

The join costs nothing extra over the network: a page's row and all its captures sit in the same part, so each holder does it locally.

**The network.**

| Table | One row per |
|---|---|
| `peers` | Peer: what it offers (storage, bandwidth, cores, memory), the storage it uses, how much of the time it is online, whether it counts as reliable, when it was last seen, and the work it has done. |
| `members` | Member key, when it was admitted, and whether it is an admin. |
| `requests` | Request: the pattern and its limit, who asked, when, which round serves it, how many pages it has captured and how many are still pending. Any member can query it. |
| `flags`, `votes` | Flag raised, with its claim and its counts for and against. Each peer's vote on it, computed from `principles` (section 6). |
| `principles` | Each peer's verdict per claim, with every change and its date. |
| `removed_captures` | Capture removed by vote, once per request that asked for it: its flag, its address, the peer that fetched it, when, and who requested it. Nothing else of it is kept. |

In any query, `me()` is the asking peer's own key.

**Helper functions are deferred.** Reading a capture's visible text in one call, CSS selectors, an HTML table as rows, comparing two captures, and search will be useful, and none is in the first version. Until then the text of a page is read through `dom`, `json` and `csv`. *(Decided)*

**Coverage and verification are questions, not attachments.** "How much of this host do we have, and how fresh?" is a query on `hosts`, `pages` or `captures`. "Which peer fetched this page, and did another fetch the same?" is a query on `captures`, where each row names its peer. A user who does not ask gets rows and nothing more. *(Decided)*

Queries have memory, time and output limits and can be cancelled. They can read these tables and nothing else: no files, no network, no extensions.

## 4. A network

A network is a group of peers that share one corpus. Whoever starts it is its first **admin**. A new installation asks to join the main network, the first one, started by this project, by default. *(Decided)*

The admins publish a signed, numbered **network record**. It holds the network's configuration. Admins choose every value in it, within the technical limits the program enforces, and the right values are found by running a network.

- its name, and its **rules** in plain words, which the program does not read
- its **capabilities**: whether robots.txt is honoured, and later whether pages are rendered in a browser and whether bot blockers are got past
- its **limits**: the rate per site for one peer, the rate per site for the whole network, and the most pages one round may capture
- its **resource minimums and defaults**: for storage, bandwidth, cores, memory and time online, the least a peer must offer, and the amount that setup proposes. Setup shows the defaults and does not print the minimums. An offer below a minimum is refused with a message saying so
- how many copies of the data are kept
- its **claims** and **default principles** (section 6)
- its other settings: how reliable a peer must be to count as reliable, how much storage is kept free, how much computing a peer needs per amount of data, and the limits on queries
- its **member list** and its **admins**

**Admins.** *(Decided)*

- A person joins by sending an access request with what their peer offers. An admin approves it by signing the peer's key. That signature is the peer's **membership pass**. The newcomer learns of it from `owc status`. There is no email.
- A peer shows its pass when it talks to another peer, and anyone can check it knowing only the admins' keys. Nobody has to look a peer up in the member list. The keys of former admins stay in the network record, so the passes they signed stay valid after they leave.
- An admin can remove a peer from the network, by adding its key to a short signed list of removed peers.
- An admin can make other members admins. So a network can outlive its first admin, who hands the role to others and leaves.
- Admins do all of this with the `owc peers` family of commands.
- Each change is a new version of the network record, signed by an admin. A change names the version it builds on. If two admins publish changes to the same version, the one whose admin key sorts first stands, and the other admin is told to redo theirs on top of it. *(Proposed)*

**Who holds what.** Things are fetched when needed, not copied to everyone. Everything shared is signed, by an admin or by the peer it belongs to, so it can be fetched from any peer and checked. *(Decided: fetch when needed. Proposed: the split.)*

| Who | Holds |
|---|---|
| Every peer | Its own key and membership pass, the admins' keys, the short list of removed peers, a few reliable peers to start from, its own principles, and the parts of the corpus placed on it. |
| Reliable peers | Also the shared state: the network record, the member list, the list of reliable peers, everyone's principles, the flags, and a short summary of every site. And the books of the sites they keep (section 5.1). |
| Fetched when needed, and cached | The rules, the settings, and anything else in the rows above that a peer does not hold. |

**A peer belongs to one network.** To join another it leaves the one it is in, and that network's data stays behind in its own folder. *(Decided)*

**No query without the minimum.** A peer answers queries only from members whose peers offer the network's minimum. Nothing checks, at first, that a peer delivers what it offers. *(Decided: the rule.)*

**No request budget, for now.** Any member may request as much as the network can carry. If someone abuses that, the remedy is a budget that grows with what a member's peer has contributed (section 6). Nothing has to be prepared for it now: every request names who asked, and every capture names the peer that fetched it, so the numbers will be there when they are needed. *(Decided)*

**Two kinds of peer, and no more.** Laptops that sleep and machines that never do must both work. Each peer's share of time online is measured and published, and a peer is either reliable or not. There are no other tiers. A bookkeeper is not a third kind: every reliable peer keeps the books for some sites, as one of its chores. The chores that need staying power go to reliable peers: keeping sites' books, holding the shared state and counting votes, relaying, and holding the copies that must always be reachable. A peer that stops being reliable loses them automatically. A laptop crawls, computes and holds extra copies while it is awake. *(Decided: all kinds must work, two kinds only. Proposed: the rest.)*

**Identity.** Every installation creates a key pair on first run. The public key is the peer's identity. Captures and notes are signed with it.

## 5. How the network does its work

### 5.1 Crawling

**A site is the unit.** A site is a registered domain, such as `example.com` or `wikipedia.org`, worked out with the public list of domain suffixes, using its registry entries such as `com` and `co.uk` and not the ones added by hosting companies. Every host name under it, such as `shop.example.com` or `en.wikipedia.org`, belongs to that site and appears in `hosts`. Requests, rounds, bookkeepers, rate limits and storage are all organised by site. *(Decided: one concept. Proposed: the details.)*

One consequence: a request for a domain that hosts many people's sites, such as `wordpress.com`, covers every site hosted there, under one rate limit.

**A request.** A member requests an address pattern, and their peer sends a signed request note to the bookkeepers of the site it names. It is not sent to every peer. A pattern is always written the same way, and `*` matches anything, including slashes. *(Decided: always a pattern, with an optional page cap. Proposed: the details.)*

- `*.example.com/*`: every page on every host of the site, including `example.com` itself.
- `example.com/*`: every page on that one host.
- `en.wikipedia.org/wiki/*`: one path on one host.
- `en.wikipedia.org/wiki/*/world`: a wildcard in the middle.
- `example.com/foo/bar/12`: a pattern with no `*` matches only itself, so it is one page, fetched once.

The site is worked out from the pattern. `--from` names a page to start from. `--limit` caps how many pages a request captures, and the network record sets a ceiling no request can exceed. A member can also request a file of patterns, one per line, each with its own limit if needed, up to 10,000 lines at a time. Single addresses are just patterns without a `*`, so there is only one kind of request. Requests are the only way anything enters the corpus. Every request is scheduled at once; how soon it comes back depends on how busy the network is. *(Decided)*

**A round.** Each request is served by one round. Where it starts: *(Decided)*

- A pattern that begins with `*.`, such as `*.example.com/*`, starts at the front page of the name that follows.
- Any other pattern starts at its fixed part, before the first `*`.
- If that address gives nothing, the host's front page is fetched once, to look for matching links.
- `--from` names a starting page instead.
- A starting page that does not match the pattern is fetched only to find links. It is not kept.

From there the round follows only links that match the pattern and captures each page once. So a pattern limits both what is captured and what is followed: a matching page that is not linked from the start or from another matching page is not found, and neither is a host that nothing links to. The round ends when nothing is left to fetch or the limit is reached. Nothing repeats by itself: to crawl a site again, a member requests it again. A request whose scope is already covered by a running round joins that round, and the round records every request it serves. *(Decided: crawl by links, each page once per round, no intervals, patterns and limits. Proposed: the rest.)*

**Many sites at once.** Rounds for different sites run in parallel. How much capacity each gets depends on how many members requested it and on the rate limits, since a site can never be crawled faster than its limit however much capacity is free. *(Decided)*

**Who does what.** Every member crawls. *(Decided)* How the work is handed out is proposed:

- Each site has a small group of **bookkeepers**, about three: one active, the others standing by. They are worked out from the site name and the list of reliable peers, so every peer reaches the same answer with no election. Each site has different bookkeepers, so no peer is in charge of the network.
- A bookkeeper does three chores for its site: it keeps the to-do list (the frontier: addresses found and not yet fetched this round), it hands out the work at the site's rate limit, and it keeps the list of which peers hold which part. It has no say over content, votes or membership.
- **How a round starts.** The to-do list begins with the round's starting address. The first batch is that one page. The peer that fetches it returns the links it found. The bookkeeper keeps the ones that match the pattern, drops the ones already seen, and adds the rest to the list. Batches grow as the list grows.
- Work is handed out as **leases**: short-lived permissions to fetch a few addresses, at a stated pace. A peer returns the links it found to the bookkeeper, and its captures to the part's **sealing peer**: one reliable holder of that part of the site. The sealing peer accepts captures only under a lease the bookkeeper confirms is current, checks for unchanged text, and seals segments. The other holders copy the sealed segments, so every copy is identical. A lease is done when both its captures and its links have been accepted.
- A lease not returned in time goes to another peer. If the first peer returns late, its captures are dropped. So each page has one capture per round, but a site may occasionally see a page fetched twice.
- Peers do not pass found links straight to each other, because two things need one place that sees everything: the list of pages already seen, so that nothing is fetched twice, and the rate at which the whole network is hitting the site.
- Work goes to peers by suitability: spare capacity, a connection not already fetching that site, and whether the peer already holds that site's data. A peer that fails its share of a site is probably not the right peer for it, and its work goes to another. *(Decided)*

**Where the books are kept.** In a small database file on each bookkeeper's disk, the same embedded database every peer uses for its settings. Per site it holds the requests being served, the to-do list (address, state, who has it, when the lease runs out), the progress counts, which peers hold which part, and the list of segments in each part. The active bookkeeper sends every update to the standbys.

**Quorum.** A bookkeeper hands out work only while it can reach at least one of the site's other bookkeepers: two of three, which is a quorum, the rule clusters of servers use. Two separate groups cannot both hold two of three, so if the network splits, at most one side keeps handing out work, and the site's crawl pauses on the other until they can reach each other again. If the two standbys can reach each other and not the active bookkeeper, the next in line takes over. *(Decided)*

**Losing all three.** If all of a site's bookkeepers are lost at once, its running round ends and has to be requested again, and the peers holding its parts report them to the new bookkeepers. *(Proposed)*

**Rate limits.** Two apply to every fetch. *(Decided)*

- **Per peer, per site.** One peer never sends more than this to one site.
- **Per network, per site.** All peers together never send more than this. The site's active bookkeeper enforces it, and each lease carries its pace, so the limit governs actual fetches and not only how fast work is handed out. Because a bookkeeper needs a quorum to hand out work, a split network cannot double the load.

So adding peers does speed up one site, until the network's limit for that site is reached. After that, more peers only help other sites.

The numbers in the network record are ceilings. Below them, the network finds each site's real limits by watching two signals. *(Decided)*

- **A jump in the site's response time**, seen across peers, means the site as a whole is near its limit. The bookkeepers slow the whole network down for that site.
- **"Too many requests" answers to one peer** mean that peer has reached what the site allows a single visitor. That peer slows down, and the others carry on.

No setting turns the limits off. Separate networks do not know about each other, so their loads add up, and we say so.

**What the program always refuses.** Addresses that are not public `http` or `https`. Private, local and internal network addresses, checked at every redirect. Sending credentials, filling in login forms or paying. Responses over the size limit. Pages and hosts on the network's blacklist (section 6).

**What a network decides.** Whether robots.txt is honoured. The main network will not honour it: the public web is whatever a person can see without logging in or paying, and what a person may open in a browser, their code may open too. *(Decided)*

**Later capabilities.** Rendering pages in a browser, and getting past bot blockers, become capabilities in the network record (stage SX). When a network turns one on, every member does it. Every capture names how it was fetched, so they can be told apart. Only the finished page is kept, as text.

### 5.2 Storing

**A site does not have to fit on one peer.** A site is split into **parts** by address: every page belongs to exactly one part, and every capture of that page, from every round, goes to that part. So a page's whole history always sits together. Each part is a series of **segments** of bounded size, and all the segments of a part are kept by the same group of peers, as many as the network record asks for. A large site is spread over many parts and many peers. Its bookkeepers keep the list of which peers hold which part. *(Proposed)*

Keeping a page's history together is what makes several things cheap: finding the latest version of a page, comparing it with the one before, and storing an unchanged page only once.

**Rows.** The peer that fetches a page parses it there and then, to find its links. The rows that are stored are built by each holder from the text, with the same fixed parser, so copies carry only the compressed text. That saves bandwidth, since rows are larger than the text. A holder builds rows once per distinct text, however many captures point to it. When the parser changes, new rows are written beside a segment, marked with the new version. *(Decided: parse during ingestion, copies carry text only. Proposed: the rest.)*

**An unchanged page is stored once.** If a new capture of a page has exactly the same text as the one before, it records the capture and points to that text instead of storing it again. Removing one of those captures deletes the text only when no remaining capture points to it. Many pages change rarely, so this saves much of the storage and copying for sites crawled more than once. *(Proposed)*

**Segments never change, except by removal.** A segment is named by its fingerprint, so any copy is as good as any other, and a query can use whichever holder answers. A removal by vote rewrites the segments it touches under new fingerprints and deletes the old copies. *(Proposed)*

**Where copies go.** *(Proposed)*

- A peer is given no more data than it can compute on. Each network sets how much computing a peer needs per amount of data held. *(Decided)*
- The copies that must survive sit on peers that are reliably online, and are repaired when lost. Copies on peers that come and go are extras that make queries faster. They are never repaired.
- Copies are spread across different places and regions where possible.
- A new copy is pulled in small pieces from every other holder at once, as BitTorrent does, so repair speeds up as holders are added and no single peer carries it. Where traffic goes through relays, their bandwidth is the ceiling.
- How soon a missing copy is replaced depends on how many are left. With most copies still there, the network waits, because the holder is probably asleep. With one lasting copy left, it repairs at once. The waiting times are found in practice, in N1a. *(Decided: be careful not to lose data. Proposed: the rule.)*

There are no private copies and no private data. Nothing is dropped to make room.

**When the network is full, it stops.** Full means the reliable peers' storage, where the lasting copies live. Spare disk on laptops does not help. Some of it is always kept free for making new copies when a peer leaves. When the rest is used up, new rounds do not start and running rounds pause, keeping their unfinished work, until space returns. A member's status says which resource the network is short of, and anyone can see it in `peers`. That is the signal to bring in more members. This is a community effort, and a network grows by its members growing it. *(Decided: stop when full. Proposed: the rest.)*

### 5.3 Querying

**The point is to work where the data is.** A query is split so that each peer holding the data does as much of the work as it can and sends back as little as it can: aggregates, summaries, shortlists. Rows can be exported too, in bulk. Only very large exports are refused, because the network is there to compute what you need, not to be copied down. *(Decided)*

**Where the small tables come from.** Nothing is kept on every peer just in case. Any reliable peer answers `hosts` for the whole network from the site summaries, which each site's bookkeepers publish to the reliable peers when a round finishes and after a removal. So `hosts` describes finished rounds. A running round's progress is in `requests`, answered by that site's bookkeepers. `links_to` can be large, so it is kept with each site's own holders and fetched when a query asks for it. Any reliable peer also answers `members`, `peers`, `principles`, `flags`, `votes` and `removed_captures`. Votes are computed, never stored. The site a query needs is worked out from its `site`, `host` or `url` conditions.

**What the holders do.** *(Decided: where the result stays exact.)*

- Filter, compute per row, and match text.
- Count, sum, find the smallest and largest, and group, sending one row per group instead of the rows behind it.
- Keep only their own top rows when the query asks for the top N, and sort what they send, so your peer only merges sorted piles.
- Work on a page's whole history, such as its latest version or what changed since the round before, because a page's captures all sit in one part.
- For a query that combines two tables, receive a compact list of the keys that can match from your peer first, and send back only rows that match.
- Send results packed column by column and compressed.

**What only your peer can do.** Plan the query, find out which parts hold the data, merge the partial results, finish joins between data held in different places, sort the final answer, and enforce the limits. There is no central server: for any one query, the only meeting points are your own peer and the bookkeepers of the sites it touches, who say which peers hold which parts.

**When the result would be too big.** A query stops as soon as it is known to need more rows at your peer than its limit allows, and says at least how much it needed, so the query can be narrowed. Lists of keys sent to holders for a join count toward the limit. *(Decided)*

**Exact answers only.** Counting distinct values is exact, by merging the values each holder sends. When there are too many distinct values for that, the query reaches its limit and says so. Approximate functions are not offered until a real need appears. *(Decided)*

**Not in the first version.** Holders passing rows to each other, so that matching rows meet somewhere other than your peer. Big distributed databases do this for large joins, but across home connections it is too heavy. It can be added if pulling to your peer turns out too limiting. *(Decided)* Following links many steps across the whole corpus, or ranking every page by its links, is a background job for later, not a query.

**Reliability.**

- If the first holder asked is slow, your peer asks another holder of the same part and takes whichever answers first.
- If no holder of some needed part can be reached, the query fails loudly, with a message naming what it could not reach. It never returns partial rows as if they were complete, and it does not wait. *(Decided)*

**Speed.** Expect seconds to minutes. A query that names sites is the fastest. A query that names no site reaches every holder in the network, is the slowest, and fails if any one part cannot be reached, so on a large network it is expected to be rare. A new capture can be queried once its segment is sealed and placed. How long that takes, and whether it is bearable, is something the first networks will teach us. *(Decided)*


## 6. Flags and votes

This is the only way content leaves a corpus. No list of forbidden content is built in. The members decide, each through principles set in advance. *(Decided)*

- **Claims.** Part of the network record: a numbered list of the things that can be claimed about content, each with a one-line description. For example: 1, sexual material involving children. 2, intimate material about a person, published without their consent. 5, personal information about the private person asking. A claim is referred to by its number.
- **Principles.** Each peer holds one verdict per claim: **for** removal or **against** it. A new member starts with the network's defaults and can change them at any time. Every peer's principles are published, and every change is dated and signed.
- **Flag.** Any member can flag one capture, a page (every capture of that address), or a whole host. A flag carries exactly one claim, by its number, and an optional note of up to 280 characters. The claim is taken as stated.
- **Vote.** A peer's vote on a flag is its principle for the flag's claim, as it stands when the flag is counted. Votes are not sent or stored: they are worked out from the published principles, and the `votes` table is computed that way. A peer that is asleep still votes. No person has to look at the content, and no AI is involved. *(Decided: the machine votes on the human's behalf. Proposed: computing votes instead of sending them.)*
- **Result.** One peer, one vote. Content is removed when more than half of the peers on the member list are for removal.
- **A flag acts at once.** Because votes are computed, the result is known the moment a flag is counted. Under a claim that most peers' principles are for, one member's flag removes the content, even a whole host, at once and for good. Under a claim that most are against, nothing happens. This is accepted. The brakes are the claims and defaults the admins choose, and admins removing members who misuse flags. *(Decided)*
- **Later: proof.** The maintainer expects claims and principles to become more nuanced, for instance a flag carrying some proof that peers' principles can check. Nothing is designed for that yet.
- **Who counts.** One peer counts each flag: the active bookkeeper of the flagged site, which like every reliable peer holds the member list and everyone's principles. It counts only while it has a quorum, so the two sides of a split cannot both count. It fixes the count once, from what it holds when the flag arrives, publishes the signed result to the reliable peers, and tells the peers holding the content to delete it. The result is final, and any peer can fetch the same principles and check it. *(Proposed)*

When content is removed, every peer that holds it deletes the captures, their text and their rows. Text that a remaining unchanged capture still points to is kept until none does. A peer that was away checks for removals before it serves anything. *(Decided)*

- **The flag is the trace.** It stays after the content is gone, and records what was flagged, under which claim, the votes, and for each removed capture who requested it, which peer fetched it and when. Flags and votes are tables, so anyone can inspect any of them.
- **Removal flags are the blacklist.** A page or host removed by vote is never fetched again, and is skipped inside any later request for its site. Removing a single capture does not blacklist its page. *(Decided: the blacklist. Proposed: what each kind of flag covers.)*
- **Admins watch for patterns.** From the flags, admins can see whether one member's requests keep leading to removals, and may remove that member. They count flags, not captures: a single flag on a whole host removes thousands of captures, and a broad request such as a whole hosting domain will be behind many removals without any ill intent. It is people acting on a query, with no mechanism built for it. *(Decided)*

**Weaknesses accepted on purpose.** *(Decided. Rule 7: named, not built.)*

| Weakness | What we would do if it is misused |
|---|---|
| One person can run many peers and so hold many votes. | Count only peers that have contributed for a while. |
| The flagger's claim is not checked, and a flag acts at once. One member can delete a page or a whole host for good under any claim most peers are for. | Have flags carry proof that principles can check, or have a few randomly drawn members confirm a claim first. |
| Admins, and whoever holds an admin's key, control membership, claims and defaults, and so can tip any vote. A former admin's key can still sign passes that check out. | None. Members who see it leave and start another. |
| The reliable peers count the votes and keep the books. A peer that does not check their count is trusting it, and a bad bookkeeper can stall or misreport one site's crawl. | None. Everything they hold is signed, so anyone can check. |
| Members who are gone keep voting by their last principles until an admin removes them. | None. Keeping the list current is part of running a network. |
| A peer can report a page it never saw, or return a false count for a query. | Fetch a share of pages twice with a second peer chosen at random, and send a query to two holders. |
| A peer can claim storage it does not provide. | Ask for random stored items and compare. |
| A network that anyone can leave cannot force every copy to be deleted. | None. |
| Rate limits protect a site, not a server. Many small sites on one shared server each get their own limit. | Limit per server address as well. |
| Nothing limits how much a member requests, or how much query load it puts on the others. | Give each member a budget that grows with what its peer has contributed. |
| Flagging under a claim such as "my personal information" publicly ties the flagger's key to that page. | None planned. |

## 7. What others can see

| Your action | Who learns what |
|---|---|
| Your peer fetches a page | That site: your network address, and how the request presented itself. A site may respond by blocking that address or by showing it more "prove you are human" checks, which also affects ordinary browsing from the same connection. |
| Your peer connects to other peers | With relays, the relay it goes through: your network address. Other peers: nothing about where you are, unless they run that relay. With direct connections, the peers it talks to. |
| Your peer captures a page that prints its visitor's address or city | Every member: that page content, in a capture that names your peer |
| You request a pattern | That site's bookkeepers, and anyone who queries `requests`: the pattern, under your key |
| You run a query | The peers that answer parts of it: those parts, and your key |
| You flag content, or set your principles | The reliable peers, and anyone who queries `flags` or `principles`: the flag, your verdicts, your key |
| Your peer announces its resources | The reliable peers, and anyone who queries `peers` |
| You ask to join | The admins: your peer key and what it offers |

What a member is interested in is public within the network. We do not claim anonymity. *(Decided)*

**Your network address.** Two groups could learn it: the sites a peer fetches, and the other peers.

- **Sites always see it.** A fetch comes from the member's own connection, and nothing in the network changes that. A member who does not want their home address used runs their peer somewhere else, or behind a VPN of their own. Sites block such addresses more often, so those peers will fail more of their share.
- **Whether other peers see it is not settled.** How peers connect is benchmarked in the lab, in N1a, before it is decided. Three candidates: relays; direct connections through home routers, as BitTorrent and IPFS do, which hide nothing but have no bottleneck; and routing through several peers, as I2P does, which hides addresses even from relays but is slower and needs a separate component. If direct connections won, peers would see each other's addresses, and could tie them to requests and principles. Later, a peer may be allowed to choose its connection mode when it joins. That is a choice about how it connects, not about what work it does, so it does not break rule 3. *(Decided)* Tunnels through relays are preferred, if they can carry the load. *(Decided)*

**If relays are chosen:**

- **Other peers do not see your address.** Peers talk to each other through tunnels: a connection passes through a relay, encrypted from end to end, so each side sees the relay and not the other's address. This matters because requests, flags and votes are public under a peer's key. If a key could be tied to a home address, a member could be targeted for how their peer voted.
- **The home machine calls out, and nobody calls in.** A peer opens a connection to its relays when it starts and keeps it open. Whatever is meant for that peer travels back down that open connection. Nothing has to be opened or configured on a home router. The relay function is part of the OWC program itself, with no outside service involved.
- **A relay is an ordinary peer** that is reliably online and reachable from outside, started with `owc relay` from the same program. It crawls, stores and computes like any other peer, and also passes traffic for others. A relay sees the addresses of the peers that use it, and cannot read what passes. Relaying counts as contribution. At first the relays are the project's own machines. *(Decided)*
- **Relays around the world.** The project may run relays on every continent once the network has enough use to justify the cost, and anyone else can do the same with one command. *(Decided)*
- **The cost is bandwidth and speed.** Everything that moves between peers passes through a relay, so relays carry all the copying of data. Relay capacity becomes one more resource a network can run short of. The relay built into the library proposed is meant for short, light connections, so a relay for bulk data is something to build.

## 8. Parts list

"Reuse" means an existing open-source component. "Build" means OWC-specific work.

| # | Part | Reuse or build | First needed |
|---:|---|---|---|
| 1 | Test fixture corpus of saved pages, and a test server that imitates slow, broken and hostile sites | Build | S1 |
| 2 | Fetcher with rate limits, refusals and the text check | Build on an HTTP library | S1 |
| 3 | Crawl of address patterns, in rounds, with limits | Build | S1 |
| 4 | Store: segments of capture records and text (rows from S2) | Build on Parquet | S1 |
| 5 | Peer key and signing | Build | S1 |
| 6 | Deterministic parsers to rows: HTML and XML to `dom` and `links`, JSON to `json`, CSV and TSV to `csv` | Build on html5ever (an HTML parsing library) and standard parsers | S2 |
| 7 | SQL engine with the corpus tables | Build on DataFusion | S2 |
| 8 | Command line: SQL, requests, settings | Build | S2 |
| 9 | Connection between peers, and `owc relay` able to carry bulk data; the connection mode chosen by benchmark | Build on libp2p | N1a |
| 10 | Network record, member list and membership passes | Build | N1a |
| 11 | Request notes, bookkeepers, frontier and leases, per site | Build | N1a |
| 12 | The two rate limits across peers | Build | N1a |
| 13 | Parts and segments, placement, copies in pieces, repair, storing unchanged pages once | Build | N1a |
| 14 | Distributed queries: work at holders, merging at the asking peer, join filters; host summaries with `links_to` | Build on DataFusion | N1b |
| 15 | Network tables: members, peers, requests | Build | N1a |
| 16 | Resource announcement and limits; measuring time online, the list of reliable peers, and moving chores when it changes | Build | N1a |
| 17 | Claims, published principles, flags, computed votes, removal | Build | N3 |
| 18 | Installers and update notice | Build | N3 |
| 19 | Access requests and the `owc peers` admin commands | Build | N3 |
| 20 | Browser rendering, then getting past bot blockers, as network capabilities | Reuse an installed browser | SX |
| 21 | Handing the member list to a rule, and starting a network as an ordinary feature | Build | N4 |
| 22 | Helper functions (visible text, CSS selectors, tables, comparing captures, search), agent interface, app | Build | Later, by demand |

**Licence:** MIT. Anyone may use, change and sell OWC, and copies must keep the copyright notice. *(Decided)*

Implementation language: Rust, because the main candidate components are Rust libraries and it produces a single program. *(Proposed)*

**Left out on purpose:**

| Not included | Why |
|---|---|
| Per-peer choices about what work to do | In or out (rule 3). |
| Coverage or verification attached to results | Ask for them in SQL (rule 5). |
| Saved results, identical reruns and evidence bundles | SQL in, results out. Nothing is stored back into the network. |
| Private lists of pages, and automatic re-crawling on a timer | One way in: a request, scheduled at once. A new crawl is a new request. |
| Request budgets | Everyone gets what the network can carry, until someone abuses it (section 6). |
| Email | Newcomers check `owc status`. Admins work through `owc peers`. |
| Private data | Everything belongs to the network. |
| Legal or moral rules, and lists of forbidden content | Each network's policy, and its members' votes. |
| AI in the tables or in voting | Fixed code only. |
| Images and other media | Text only. |
| Logging in or paying to reach a page | Outside the public web. |
| Tokens or a blockchain | Not needed. |
| User-defined code on other peers | A safety boundary. |
| Inspecting or judging queries | The network has no opinion on what people ask. |

## 9. Open questions

| Question | Settle by |
|---|---|
| The exact list of text formats kept | S1 |
| Rules for addresses that differ only trivially, so a round does not loop | S1 |
| Fixed rules for deciding that a response is not the real page, such as a "prove you are human" page, so that `is_complete` can say so | S2 |
| How the asking peer learns the full list of parts to read, and the default limit on rows brought to it | N1b design |
| How peers connect: relays, direct, or routed through several peers. Benchmarked first. | N1a (measured) |
| How many bookkeepers a site needs, how their copies of the books are kept in step, how the list of reliable peers is agreed, and what happens to a round when that list changes | N1a design |
| How much computing a peer needs per amount of data, and the other resource minimums and defaults. All are configuration, found by running a network on real data. | N1 and N2 (measured) |
| How large the reliable core must be for a network of mostly laptops to stay available | N1 and N3 (measured) |
| How long a new capture takes to become queryable, and whether that is bearable | N1b (measured) |
| Whether cold raw text should later be stored in a more space-saving coded form instead of full copies. Coded data cannot be queried in place. | N4 |
| Handing the member list to a rule, and carrying data into a new network when leaving | N4 design |
| How big a part is, and how one is split as a site grows | N1a design |
| Very large sites whose frontier does not fit on a few bookkeepers | N4 |
| How a flag could carry proof that peers' principles can check | When flags are misused |
| Small published summaries per segment, so that queries can skip parts that cannot match | N5 |
