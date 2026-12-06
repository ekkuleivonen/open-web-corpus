# Open Web Corpus: Decisions

*The choices that are settled. The [architecture](architecture.md) marks them as Decided where they apply, and the [schema](schema.md) lists the tables. Open questions are in the project's discussions. Terms are defined in the [glossary](glossary.md).*

A decision can be changed, but it takes a strong case. Raise it in the project's discussions before changing a document.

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
27. **Seven corpus tables:** `hosts`, `pages`, `captures`, `links`, `dom`, `json` and `csv`. The leaf tables are keyed by capture and hold history, and `pages` points at each address's latest complete capture. Helper functions are deferred. The [schema](schema.md) has the columns.
