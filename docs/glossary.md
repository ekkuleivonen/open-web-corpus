# Glossary

## Network and fleet

**Network** — One or more peers that can work together. Sharing a network doesn’t give you control over other members’ peers. A peer in **solo mode** has not opened or joined a shareable network yet.

**Solo mode** — A local-only peer on one computer that has not created or joined a network yet. It captures, crawls, indexes, queries and saves views locally, with networking disabled and invitations refused. Adding a computer or inviting someone promotes it in place; joining a network **moves** it there.

**Move** — What happens when a computer changes network. It gets a new peer ID, and the captures its fleet fetched are signed again and delivered through the new network’s ranking. Captures other fleets fetched stay in the network it leaves. In the desktop app all your computers move together.

**Leaving peer** — A peer that offers no storage while a command hands its pages over for deletion. Every ranking leaves it out. Its files stay in place until deletion. If the command stops before the peer marks itself for deletion, it offers storage again with its previous limits. If deletion stops after the peer marks itself, it waits for the person to decide whether to finish deleting it or keep a restored folder.

**Handover** — Passing each segment to its current archivers. A displaced holder waits for every current archiver to confirm all its sealed chunks by hash. When deleting a peer, one freshly confirmed copy elsewhere for each segment is enough. A leaving peer cannot confirm a copy. Until the leaving peer reports that every holder has confirmed, answers about the collection can be incomplete.

**Network ID** — The public identifier of one network. It doesn’t grant access to the network.

**Peer** — One running copy of Open Web Corpus.

**Complete peer** — A peer whose browser for its release has rendered a real page since it started, whose internet connection is working, whose clock has not been found to be more than five minutes out and which has not been removed from its network. Only a complete peer fetches, dispatches, requests crawls or runs SQL or searches. Any peer can hold and answer. Its peer report says whether it renders pages. When a peer cannot be used, it locks with one plain reason and one fix; it also locks after about a minute if the internet drops while it is running, or while it checks again after a clock jump.

**Site clock** — The newest date the dispatcher uses for a site. It keeps that date across a small backward correction and ignores any date more than five minutes ahead of the computer’s clock, including one in a saved checkpoint.

**Clock difference** — How many seconds this computer is ahead of the web’s time, negative if it is behind. The browser reads the check page’s HTTP Date plus its Age in seconds, if present. If only one host gives a usable time, its reading counts. Otherwise two hosts must agree before a clock difference locks the peer. Hosts are counted after redirects.

**Peer ID** — The public key of one peer. Each new peer gets a separate private key, the **peer key**.

**Fleet** — One or more peers you manage within a single network. You have a separate fleet in each network. Every peer belongs to one fleet and shares its fleet secret.

For example, you manage the peers on your laptop and home server. Alice manages the peer on her desktop. If all three peers join the same network, your fleet still consists of just the two you manage.

**Fleet secret** — The private key shared by your fleet. Keep a copy somewhere safe so you can recover the same fleet. Its public key is the **fleet ID**. The desktop app calls the computers in your fleet **your computers**.

**Invitation** — A signed message that lets a new peer join a network. It includes the network name, if any, the contact details of the peer that made it and the peer IDs of its other **contacts**. It can be checked offline. Signing doesn’t hide its contents.

**Contact** — A peer that an invitation names, so that a new peer can find the network. The peer that made the invitation, the **inviter**, is always one. The **ranking** picks up to three more, the most reliable first, and the invitation gives only their peer IDs. Being a contact gives a peer no say in who may join.

**Network invitation** — A reusable invitation to join a network with your own fleet. It doesn’t contain the sender’s fleet secret. Anyone with a copy can join and invite others.

**Fleet invitation** — A private invitation to add another peer to your existing fleet and network. It contains the fleet secret. Never publish it.

**Fleet binding** — A fleet signature linking a network ID and peer ID to the fleet ID. The peer also signs this binding. Other peers can check the **signed fleet binding** even when the peer is offline.

**Admission** — Both peers checking network membership and signed fleet bindings before allowing a new Iroh Gossip connection. An **approval** is short-lived permission for one such connection to or from one peer ID in this network.

**Known peer** — A peer whose signed fleet binding has been checked, not necessarily a current neighbour.

**Neighbour** — A peer this peer exchanges messages with through Iroh Gossip, over a direct or relayed connection.

**Connection** — How a peer reaches its neighbours. **Direct** means straight to the other computer. **Relayed** means through a relay server, which passes on encrypted traffic it can’t read. On the board it sums up the last seven days, so it can also be **mixed**, or **not known yet**. It changes only when the week is clearly different, and it is the **steady connection** the ranking uses. `owc status` shows the connection to each neighbour as it is now.

**Removal** — A signed decision by a fleet to stop accepting one of its peer IDs in the network. It doesn’t change which fleet made past captures or invalidate the fleet secret.

**Fleet update** — A signed fleet binding, together with the removal if the fleet has removed that peer ID.

## Board and ranking

**Contribution** — The storage, CPU and memory a peer offers its network. By default OWC offers half of the CPU, half of the free memory and half of the free space. The owner can save other amounts, up to everything the computer has. They are estimates, not reservations. The storage part, **storage offered**, is a total that includes **OWC usage** already stored on the peer. A peer refuses to start if it cannot read its settings or cannot offer a positive amount of each resource. A **contributor** is a peer making that offer.

**Storage offered** — The storage part of a peer’s **contribution**, including **OWC usage** already stored. Setup persists it in `contribution.json` so `owc status`, `owc board`, the desktop app and the ranking all use the same total and it does not change as OWC stores data.

**Capacity** — Total logical CPU cores, memory or space on the filesystem holding the peer’s data. **Available** is an estimate of how much is free now. For storage it leaves out the last 256 MiB, which OWC keeps free to finish its files. A **saved limit** is the amount the owner chose. It replaces the default half, and OWC offers less while less CPU or memory is available.

**OWC usage** — CPU time and resident memory of the peer process over a measured period, and the bytes OWC has stored, including tables.

**IP country** — A country estimated from the peer’s public direct IP addresses, when they agree. It need not be where a person lives or where a capture was made. Each capture keeps the fetcher’s IP country, when known, as `fetch_country`.

**Data centre** — A place that hosts servers. A peer looks up its public direct IP addresses in a table that comes with OWC. If they all belong to data centres, its peer report says so, and the ranking for Fetch names it after the other peers that can fetch. Otherwise the answer is not known. Nothing in the report says that a peer is in a home.

**Uptime record** — A peer’s own private record of when it was **on** and **off** over the last 30 days. It starts when the peer joins its network, so earlier time counts as neither on nor off. A peer is **on** while it runs and has internet, even if it is locked for a wrong clock or a missing browser. A restart for an update of up to two minutes counts too. A computer that is asleep, switched off or without internet is off. **Uptime** is the share of recorded time the peer was on, over the last 7 or 30 days. Only its owner sees the record. Others see the **reliability step** worked out from it.

**Reliability step** — A number from 0 to 3 that a peer works out once a day from its **uptime record** and puts in its **peer report**. Step 3 is for a peer that is nearly always on. A newcomer starts at step 1. The ranking counts a missing step as step 1.

**Sketch** — 256 bytes in a peer’s report from which others can read roughly how large the archive segments are that it holds or held in the last three days, without a list of them. Sketches can be merged, and a segment in several of them counts once.

**Total step** — A peer’s estimate of the size of one copy of everything in the network, archive and tables together. It goes up and down in steps of 10% and is part of the **peer report**. The estimate says nothing about one peer.

**Table speed** — How fast the ranking expects a peer to read tables, worked out from what the peer offers and written as an amount of data. Among peers with the same reliability step, the faster ones get more tables, up to 90% of their storage, and the rest goes to the others. It is not a limit. It is 128 GiB for each core, counting at most four, or 64 GiB for each GiB of memory, or four fifths of the storage, whichever is least.

**Disk level** — Whether the disk under a peer’s data folder is **fast** or **slow** at small reads. The peer measures it and puts it in its **peer report**. The ranking gives a **slow disk** fewer tables. A disk that hasn’t been measured counts as fast.

**Plan** — How the ranking shares the archive and the tables out over the peers on the board, worked out from their offers, **reliability steps**, **connections**, **disk levels** and **total steps**. It gives each peer a **share**, which is at most one full copy, and sets the **number of copies**. The plan is the same on every peer with the same board and names no segment.

**Number of copies** — How many archivers and how many indexers keep each segment. The **plan** works out one number for the archive and one for the tables, from 3 to 6. It is 3 when there are reliable peers with room, and higher when the peers are on less often and have room for more. With 3.5 copies, half of the segments have three holders and half have four. A network with fewer peers has one copy on each. Dispatch keeps up to three copies. When higher-ranked holders do not answer, any peer next in the ranking can step in without raising the planned copy limit.

**Not ready** — A peer can say in its report which jobs it needs time to take on. For each of those jobs the ranking tries ready peers first. The peer keeps its place as a holder. A brief delay on one request needs no report.

**Peer report** — A peer’s signed account of itself in one network, posted on the board. It says how much storage, CPU and memory the peer offers, its fleet, IP country, software version and connection, with figures on how it has been running. It says whether the peer holds any archive data and whether it holds any index data. It gives the peer’s **reliability step**, its **total step** and a **sketch** of the archive it holds. It says whether the peer still has segments for others (**displaced**). It lists any jobs the peer is **not ready** for. It says when the peer is known to be in a **data centre**, and gives its **disk level** once that has been measured. It can include no-answer notes and say when a leaving peer has handed over its last site. A peer posts only its own report. The higher signed counter identifies the newer report from that peer, even if the clock moves back. It is not a promise that the peer is ready for work. A report is **overdue** when the peer has missed two renewals in a row.

**Board** — The latest unexpired peer reports a peer has for its network. Each peer keeps a copy, saved on disk, and connected peers bring their copies into line. A report stays up for a set time after it was posted. Unless the peer renews it, it is then off the board. Different peers can see different boards while reports spread. Each peer keeps up to 1,024 reports, for three days in this release.

**No-answer note** — A line in a peer’s own report saying that another peer gave it no answer, and giving that peer’s renewal number. The **ranking** then names that peer last when choosing who to ask first. When every reply matters, it can leave the peer out and count it as unanswered. It doesn’t change who keeps data. The note stops counting when that peer starts again, clears the note or renews its report on schedule.

**Ranking** — An ordering of the peers on the board for one job, such as keeping a segment’s captures or fetching a URL. Every peer computes it the same way, so peers with the same board get the same ranking without asking each other. For the archive, dispatch and the **contacts** of an invitation, second place goes to a peer from another fleet when there is one. For fetching, peers known to be in a data centre come after the others that can fetch.

## Keeping sites

**Site** — A group of hosts under the same registered domain, ignoring private suffix entries. An IP address or a host consisting entirely of a registry suffix is its own site.

**Segment** — A fixed part of a site, shared by the archive and index. A site starts with one segment. When the newest one is full, new captures go to the next. A capture stays in the segment it was made for.

**Capture** — A snapshot recorded from one attempt to retrieve a URL, including a redirect, a failure or an attempt with no response. To **capture** a page is to record a fresh snapshot of it through the ranking. The site’s dispatcher supplies the clock, even when another peer performs the fetch. Copies share the same **capture ID**. Capturing the same URL again creates a new capture. The `captures` table contains indexed captures.

**Chunk** — One `.warc.gz` file in a segment’s archive. A segment can accumulate many chunks. An **open chunk** can grow. To **seal** it, the writer fixes its end and records its hash. A **sealed chunk** never changes. The size target is at most 256 MiB; a chunk can also seal on age or at midnight UTC.

**Damaged file** — A file that fails a check when the peer reads it. The peer keeps the file and does not count it as a copy. It replaces a damaged sealed chunk with a good copy from another archiver. If an open chunk is damaged, the peer pauses writes to that site.

**Holder** — A peer ranked to keep data for a site or segment: an archiver, indexer or dispatcher. A peer can do several [jobs](running-a-peer.md#how-holders-keep-a-site). A fetcher need not be a holder.

**Archive / Archiver** — The archive holds original captures. An archiver keeps them in open and sealed chunks for a segment.

**Index / Indexer** — The index is the set of tables built from a segment’s archive chunks. An indexer builds the tables and answers SQL. It can rebuild the tables from the archive.

**Storage proof** — Randomly chosen pieces of a sealed chunk that an archiver sends, checked against the chunk’s hash. A peer asks for one before it deletes its own copy.

**Displaced** — A peer is displaced for a segment when it still has data for it — including when it stepped in for unreachable holders — and is not one of the holders the ranking names to keep it. It then has a **segment for others**. A displaced indexer keeps its tables and goes on answering until every current indexer can. A displaced archiver keeps its chunks until every current archiver has confirmed them. The peer report says whether a peer has any segments for others.

**Moving data** — A peer is moving data when it isn’t ready for Index or still has segments for others. While a peer that matters to a question is moving data, the answer isn’t complete and says so.

**Root archivers** — The archivers ranked for the site name itself (segment 0). They keep the site’s segment count.

**Chain** — The holders for one job in ranking order. Each passes data to the next available holder. Its copy counts as durable when that holder has saved it.

**Feed** — One stream between two holders for all the segments they share. It carries changes to open chunks, seals and confirmations.

## Crawling

**Crawl** — A request to collect pages, identified by an auto-generated `site/<id>` key. The dispatcher saves its ID, pattern, starting address, page limit and start time before lending the first address. The [crawl list](running-a-peer.md#find-a-saved-crawl) on this computer shows only crawls started here.

**Collected** — The number of captures reported by the dispatcher for a crawl, including redirects and failed attempts. After an interruption the starting peer catches up from the saved checkpoint when someone next asks for progress.

**Ready to query** — How many of those captures are in the tables an indexer can answer from. A **last known** count is the most recent one the starting peer could confirm.

**Gone** — The state of a crawl when all dispatchers in the same non-empty ranking have confirmed in checks spanning at least a minute that they have no copy. A missing reply starts the minute again. The starting peer shows the last known counts.

**Status lost** — This computer had to set aside a damaged crawl list and can no longer tell what happened to a crawl. The crawl may still be running.

**Crawl request** — One `crawl` call from the **Agent** or another MCP client, asking for 1 to 20 crawls. In the desktop app you approve or decline the whole request. Each crawl then has its own key, progress and result.

**Place** — One unit of a crawl’s page limit. Each address the crawl picks up uses one, and a redirect passes its place on to the address it points to.

**Pattern** — The rule for which addresses a crawl follows. For example, `books.toscrape.com/*` matches every path on that host, and `*.toscrape.com/*` matches the site and its subdomains.

**Frontier** — The addresses still to fetch. Each site’s dispatcher saves the state of its queue in checkpoints so another dispatcher can continue without reading the archive.

**Dispatch / Dispatcher** — Dispatchers keep a site’s crawls, frontier checkpoints and end notes. The first available dispatcher in the ranking lends addresses at the site’s pace.

**Fetch / Fetcher** — The network role that requests a URL lent by a dispatcher and sends the signed capture to an archiver. It keeps nothing for this job. The capture is attributed to the fetcher’s fleet. User-facing actions use **capture**; **fetch** and **fetcher** refer to this protocol role and its telemetry.

**Fetch method** — How a capture’s document was obtained: `http` for a plain HTTP response, or `browser` for the rendered HTML snapshot captured from a headless browser (`fetch_browser` records its name and version; `NULL` for `http`).

**URL layout** — A generalised address shape that groups URLs on the same origin sharing the same path structure and sorted query parameter names, replacing numeric, hex or slug segments with placeholders. Used by the **method cache** and distinct from a crawl **Pattern**.

**Method cache** — A site dispatcher’s in-memory record of whether plain HTTP already matched the rendered page for an exact URL or a **URL layout**. It lets later similar addresses skip browser rendering while keeping sticky contradictions so pages that needed rendering stay rendered.

**Canary** — A periodic browser render triggered on a URL that the **method cache** would otherwise skip, used to confirm that plain HTTP is still sufficient for that **URL layout** and to detect site changes.

**Placeholder** — A line of a page that says only that its content is still loading, such as “Loading…” or “Retrieving data…”. OWC knows the phrase in about 20 languages.

**Empty shell** — A page whose rendered HTML still contains no meaningful public content, such as an unpopulated client-side app container, a stub that failed to load or a short page that only says it will send you elsewhere. Flagged as `empty_shell` and excluded from `pages`.

**Transfer limit** — The most a page may load while the browser renders it: 20 MiB, counting everything it sends and receives. A page that passes it is flagged `transfer_limit` and excluded from `pages`, because it may be incomplete. The capture keeps what the page showed by then.

**Takeover** — When a peer stops or cannot answer, the next available peer in the ranking takes over the work. For example, a dispatcher resumes unfinished crawls from saved checkpoints.

**End note** — The part of a saved crawl that says when it finished and whether it reached its limit.

## Reading and desktop

**Page** — A normalised URL with an unflagged capture, unless its latest unflagged capture redirects. The `pages` table points to the selected capture. The history of the URL includes other attempts too.

**Coverage** — How many of the archived captures counted by the answering indexers were ready for the question. A capture missing from those indexers is absent from both counts. Filters and limits on the result leave coverage unchanged.

**Connected peer** — The peer the desktop app or `owc mcp` uses for queries, SQL, status and new crawls. In the desktop app that is the peer on **this computer**, the one running the app.

**AI harness** — A local AI assistant program installed on your computer (such as Claude Code, Codex, Antigravity or Pi) that the desktop **Agent** view and a **SQL fix** connect to OWC over MCP using your own account or API key.

**Reasoning level** — How much a model thinks before it answers, such as low or high. Each **AI harness** says which levels each of its models offers. More thinking is slower and uses more of your allowance with the AI provider.

**Query** — Looking up captured pages in the network through the desktop omnibox or `owc query`, using a scheme-optional URL, `site:`, `page:` or `pattern:` filters, or plain text. Distinct from **SQL**.

**Search** — Finding pages by the words and phrases in their current capture, best matches first. SQL calls it as `search('…')`. **Query** uses it for plain text. Distinct from `LIKE`, which compares characters in every capture.

**Text index** — One index on each indexer of the words in the current capture of every page it holds, across all its segments. It also keeps the **visible text** for snippets. It answers **search**, and can be rebuilt from the same inputs as the tables.

**Visible text** — The text a reader of a page would see, without its title, scripts, styles or hidden elements. The **text index** holds its words, and snippets are cut from it.

**SQL** — Running read-only SQL directly over the corpus tables through `owc sql` or the desktop **SQL** view.

**Selector** — A CSS pattern, such as `article h2`, that picks elements of a saved page. In SQL, `css('article h2')` is true when the row’s node matches it. What sits in a `<template>` never matches. Selectors that need a live browser, such as `a:hover`, are errors.

**SQL fix** — A proposed correction to SQL that failed in the desktop **SQL** view, made by a local **AI harness** that cannot use OWC to request a crawl or change a saved **view**. It changes the editor only when you choose **Apply**. It is **checked** when that exact SQL ran without an error while the fix was being made, though a large result is checked only on its first rows. Distinct from **Agent**.

**Selection** — What you highlighted in **Content** in **Browse**: text, JSON values or CSV cells. It says where in the page the thing sits, as far as Browse can tell.

**Hidden text** — Text that a page’s own HTML marks as hidden, with `hidden`, an inline style or a closed `dialog`. **Content** counts it and shows it on request. Text that only a site’s stylesheet hides is shown, because captures do not keep stylesheets.

**Embedded text** — Text inside a web component’s shadow root. **Rows** lists it, but [`css()`](schema.md#pick-elements-with-css) does not match it, so **Content** only counts the components.

**Twins** — The other things on a page built the same way as your **selection**, such as the 19 other books in a list of 20. For a page about one thing, its twins are on other pages of the site.

**View proposal** — SQL, with a name, a description and a note on each column, that a local **AI harness** suggests for a new **view** of a **selection** and its **twins**. It gets the HTML around the selection and a few saved pages with a similar layout, and checks other pages too. The harness can only read. You decide whether to save the view.

**View** — A named, documented, plain (unmaterialised) SQL query saved on this **peer** under the `views.*` schema, queryable like any corpus table without storing extra rows.

**Browse** — The desktop web data browser view for navigating captured URLs and running omnibox queries. For each URL it shows the capture timeline alongside **Content** (readable offline HTML, JSON, CSV or plain text), **Links** (incoming and outgoing sites and URLs) and **Rows** (indexed `dom`, `json` and `csv` rows), plus **Capture now** to record a fresh version through the ranking.

**Agent** — The desktop investigation view inside a **Research** where you work with a local **AI harness** over ACP and MCP, using read-only SQL, inline SQL-backed visualisations (charts, maps and evidence tables) and explicitly approved crawl or saved **view** changes against the **connected peer**.

**Research** — An independent scope of work in the desktop app combining **Browse**, **SQL** and **Agent** views while keeping each view’s state intact as you switch between them. Manage researches and peer/network screens (**Crawls**, **Views**, **My fleet**, **Logs**, **Network**) from the auto-hiding left sidebar.

**Chart** — A drawing of SQL rows made by the **Agent**. There are five kinds. **Bars** compare named things. A **count over time** adds up how many fall in each period. A **value over time** shows each reading of a number and joins readings that stayed the same with a strong line. A **grid** compares two categories, or one category over time, darker for more in light mode and lighter for more in dark mode. **Dots** place each row by two numbers. Maps and evidence tables are visualisations but not charts.

**Tile** — A small square the desktop app uses to draw amounts and progress. In a chart, each tile, row or column of tiles stands for a stated amount or share, and an amount above zero always lights at least one. On the world map, each country has one or more tiles, shaded by its value. A tile pulses only while work is unfinished. The pattern behind the logo on the **Start Page** is decoration, not tiles, so its slow shimmer means nothing.

**Log level** — How serious a log entry is: `error`, `warn`, `info`, `debug` or `trace`, from most to least serious. `owc logs --level` and the level picker on **Logs** show entries at the chosen level and above.

**Start Page** — The initial **Browse** search screen of a new **Research** in the desktop app.
