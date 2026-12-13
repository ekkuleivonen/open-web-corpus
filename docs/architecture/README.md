# Open Web Corpus: Architecture

*This is the design reference, including planned features. For working features, see the [README](../../README.md) and [getting started](../getting-started.md). For operation, see [running a peer](../running-a-peer.md). Read the [overview](../overview.md) first. Terms are defined in the [glossary](../glossary.md), the settled choices are in [decisions](../decisions/README.md), and the tables are in the [schema](../schema.md).*

The design is split by area of work. Each file starts with a one-line summary and the decisions it rests on, so you can open only the areas your task touches.

| Topic | What it covers |
|---|---|
| [project](project.md) | The design rules, the licence, and what is left out on purpose |
| [peers](peers.md) | What one running peer is made of, its key, local resource limits, folder and diary |
| [admin](admin.md) | Member identity, invitations, permissions and the network record |
| [networking](networking.md) | Iroh connections, relays, recovery, peer observations and what to test |
| [crawling](crawling.md) | Crawl requests, patterns, following links and sharing work within site limits |
| [storage](storage.md) | Captures, text only, open files and segments, rows, copies, recovery and running full |
| [queries](queries.md) | The tables, local SQL and an exact answer across peers |
| [removal](removal.md) | How a removal affects reads, copies, crawling and returning peers |
| [cli](cli.md) | The commands a member types |
| [gui](gui.md) | The desktop app, and how it talks to a peer |

## What should improve with more peers?

**Proposed comparisons.** Take the [terms of 5,000 companies](../overview.md#why-share-web-data). Where does one peer fall short? Try the same workload with more peers under the same rules and per-peer limits. Count the extra disk space, processing time and bytes sent, including retries and relay traffic. These are ways to judge a design, not measured gains or new [requirements](../network/requirements.md).

| What we want | How another peer could help | What to compare |
|---|---|---|
| Collect the terms before they change | [Share different sites](crawling.md#collect-more-pages), or use several fetchers on one large site when one cannot use its full allowance. | Distinct requested pages collected by a deadline, time from first to last fetch and actual requests at each site. Neither [rate limit](crawling.md#site-rates) rises with peer count. |
| Continue while the laptop sleeps | [Run the crawl](crawling.md#let-the-laptop-sleep) on a computer that stays on. | Work finished during the absence and fetches repeated on return. |
| Avoid repeating a crawl | Use the same captures for another investigation when they already cover the pages and dates needed. | How many questions the corpus can answer without another fetch. A request for fresh evidence still needs a new crawl. |
| Keep more history | Spread different sites across disks. | Distinct captures kept at the same copy target, after allowing for [rows and temporary files](peers.md#sharing-capacity). |
| Survive a loss and stay readable | [Keep copies](storage.md#what-the-network-can-account-for) on computers unlikely to fail or sleep together. | What survives a lost disk, how often all inputs to a question are reachable and how long repair takes. Three copies in one house can all go offline together. |
| Compare versions cheaply | Keep an address’s history together on each holder. Compare the versions there. | Bytes read and sent per comparison, including the cost of placing the copies in the first place. |
| Answer a question too large for one peer | [Divide the computation](queries.md#one-answer-from-many-peers) by site. Filter and combine rows on holders. | Which exact queries now finish within [limits](queries.md#limits-and-failures), peak memory on each peer including the asker, intermediate bytes and elapsed time. |
| Answer more people at once | Use different holders of the same inputs for different queries. | Completed queries per minute and how long the slowest callers wait. This can improve even if one query runs no faster. |

Two ideas to explore:

- **Reach or comparison?** Finding one peer that can fetch public terms is different from asking what the same address showed in two regions. The latter needs two intentional [crawls](crawling.md#starting-and-following-links) and a way to say what was known about each fetcher’s region at the time. Neither a peer id nor an Iroh relay proves location. Two captures with three copies each still give two rows in [`captures`](../schema.md#captures), not six. `pages` selects at most one. Neither use changes the [fetch rules](crawling.md#fetch-rules).
- **Reuse work or share answers?** An index of words in the terms could serve many different questions. Compare building it on each holder with sharing a checked index for the same captures. Count scans saved against the cost of building, moving and updating it. A stale index must never hide a match. Sharing cached answers would also raise questions about privacy and which corpus snapshot they describe: [copies exclude derived rows](../decisions/011-parsing-at-capture.md), [queries write nothing back](../decisions/013-sql-in-results-out.md) and [diaries exclude queries](../decisions/065-what-is-written-down.md).

## What changes on a second computer?

Only one peer works today. For the planned network read the [requirements](../network/requirements.md), [facts](../network/facts.md) and [Iroh source assessment](../network/iroh.md). Follow a crawl from a laptop to a home computer and back. Each investigation below includes an experiment, not a result.

| Question | What to try first | What must still work |
|---|---|---|
| [Can the laptop sleep after asking for a crawl?](crawling.md#sharing-a-crawl) | A direct call over Iroh and the existing crawler’s saved state. | Lose the reply, repeat the request and find one continuing crawl. |
| [Can the home computer then go offline?](storage.md#keeping-copies) | Copy signed captures, including unsealed ones. Compare Blobs for interrupted transfers. | Read and verify the returned copy without its original signer. |
| [Can two requests spend the same space?](peers.md#sharing-capacity) | Reserve resources locally and reply before the body travels. | Refuse one. Account for both local and remote work. |
| [Can a query span both stores?](queries.md#one-answer-from-many-peers) | Plan with DataFusion. Send work to holders and return Arrow batches over Iroh. | Count overlapping copies once and fail on a missing input, even if no rows matched. |

[Permission between peers](networking.md#permission-to-do-work) is needed from the first exchange. [Whose authority a peer has](admin.md) becomes essential when different people share the work. Neither a global list of available peers nor a governance service is the starting point.

The same topic names group the [decisions](../decisions/README.md) and label the project's issues and discussions.

## How choices are marked

- **Decided**: a settled choice of the project.
- **Proposed**: our current design choice. Change it if testing finds something better.
- **Open**: not yet solved. Open questions are in the project's [discussions](https://github.com/ekkuleivonen/open-web-corpus/discussions/categories/q-a), and each stage's "scope and exit test" issue lists the ones it needs settled.

These marks describe whether a design choice is settled, not whether it is implemented.

Named technologies are proposed starting points, not commitments, unless a decision names one.

## Parts list

The numbers identify design components so issues can refer to them. They are not issue numbers, a completion checklist or a current implementation inventory. “Reuse” means an existing open-source component; “Build” means OWC-specific work. “First needed” places a component in the design’s stages.

The current roadmap and implementation progress live in GitHub [milestones](https://github.com/ekkuleivonen/open-web-corpus/milestones) and issues. Each stage’s “scope and exit test” issue defines what finishes it; work may bring a component forward from the stage shown here.

| # | Part | Topic | Reuse or build | First needed |
|---:|---|---|---|---|
| 1 | Saved real responses ([`testdata/`](../../testdata/README.md)), a [test server](../../testserver/README.md) that imitates slow, broken and hostile sites, and a [test world](../../testworld/README.md) that puts it on a fake internet with peers behind a home router | [crawling](crawling.md) | Build | S1 |
| 2 | Fetcher with rate limits, refusals and the text check | [crawling](crawling.md) | Build on an HTTP library | S1 |
| 3 | Crawls of address patterns, with limits | [crawling](crawling.md) | Build | S1 |
| 4 | Store: segments of capture records and text (rows from S2) | [storage](storage.md) | Build on Parquet | S1 |
| 5 | Peer key and signed capture records | [peers](peers.md) | Ed25519 and OWC record format | S1 |
| 6 | Deterministic parsers to rows: HTML and XML to `dom` and `links`, JSON and the JSON inside pages to `json`, CSV and TSV to `csv`, and the whole text of every kept capture in `documents` | [storage](storage.md) | Build on html5ever (an HTML parsing library) and xmlparser (which splits XML into its pieces). The rules of XML and the readers for JSON and CSV are our own | S2 |
| 7 | SQL engine with the corpus tables | [queries](queries.md) | Build on DataFusion | S2 |
| 8 | Command line: SQL, crawl requests, running the peer | [cli](cli.md) | Build | S2 |
| 9 | Installers and update notice | [cli](cli.md) | Build | N2 |
| 10 | Browser rendering | [crawling](crawling.md) | Reuse an installed browser | SX |
| 11 | Desktop app: a window over the control socket | [gui](gui.md) | Build on Tauri | Later |
| 12 | Connect trusted peers, authorise work and recover contact | [networking](networking.md) | Iroh and local permission checks | N1A |
| 13 | Later, by demand: helper functions, search, an agent interface, a mobile app. See the project's discussions. | [project](project.md) | Build | Later |
| 14 | Resource limits and acceptance of work | [peers](peers.md) | Build on existing limits | N1A |
| 15 | Ask a peer to crawl and keep a verifiable copy | [crawling](crawling.md), [storage](storage.md) | Iroh exchanges and existing crawler and store | N1A |
| 16 | Inventory, protection and repair | [storage](storage.md) | Evaluate Docs and Blobs; build accounting | N1B |
| 17 | Share crawl progress and a site’s allowance | [crawling](crawling.md) | Build | N1C |
| 18 | One exact answer across peers | [queries](queries.md) | DataFusion, Arrow and Iroh; build snapshot and coverage checks | N1D |
| 19 | Member identity, shared policy and authority | [admin](admin.md), [removal](removal.md) | Build only the rules the community needs | Before N2 invitations |
