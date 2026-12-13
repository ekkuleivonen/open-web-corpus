# Open Web Corpus: Architecture

[Design from the feature people use](../decisions/081-sharing-work.md). One peer works today. Distribution is planned. The [overview](../overview.md) explains why it matters; the [requirements](../network/requirements.md) say what must stay true. Use the [glossary](../glossary.md) and [decision index](../decisions/README.md) for terms and settled choices.

## What should a person be able to do?

Take [two investigations of the same terms](../overview.md#why-share-web-data). One person wants to know which companies mention AI training. Another wants to compare cancellation policies. The second investigation may need no new crawl.

| Task | Start on one peer | What the person can check |
|---|---|---|
| Collect terms | [Request a crawl](crawling.md#requests-and-crawls) from the [command line](cli.md#daily-commands) or [desktop app](gui.md#start-page-and-workspace). | Which addresses were reached, what came back and how many pages were captured. |
| Keep the evidence | [Keep each capture](storage.md#evidence-and-derived-data), including failures. Request another crawl to revisit. | Which peer fetched each version and when. Inspect the original text even when parsing failed. |
| Investigate a change | [Query the tables](../schema.md#how-the-corpus-tables-fit-together) with read-only SQL. | `pages` for the present, `captures` for history. Check [coverage](../schema.md#coverage-freshness-and-provenance) independently of matches. |
| Control the cost | Inspect [status](cli.md#daily-commands) and the [diary](peers.md#the-diary). | Individual operations already have limits. Setting and inspecting a whole peer’s contribution is [planned](peers.md#sharing-capacity). |

The interface describes the work. Decide what peers exchange separately from how one peer organises its queues, files or query plans.

## What should improve with more peers?

**Proposed comparisons.** Use the same workload, site rules and per-peer limits. Compare with what one peer actually does, including the case where it already does enough. Report the extra disk space, processing time and traffic, including retries and relays. If the question exceeds one peer’s limits, check against a known answer independently. These are experiments, not results.

| Constraint | What to try | What would show a benefit? |
|---|---|---|
| The laptop needs to sleep | [Delegate the crawl](crawling.md#let-the-laptop-sleep) and bring back a copy. | Progress while the laptop sleeps, then a local answer while the fetcher is off. |
| The collection takes weeks | [Divide sites or share a large one](crawling.md#collect-more-pages). | More distinct requested pages by a deadline and a shorter time from first to last fetch, within both site limits. |
| One place may see only one version | [Compare public versions](crawling.md#where-a-page-was-fetched) from different places. | Can a reader tell which differences were observed and what is known about location? This feature is open. |
| One disk cannot keep the history | [Spread sites across disks](storage.md#where-to-keep-history), keeping related versions together. | More distinct evidence at the same protection level after allowing for copies, rows and temporary space. |
| A disk fails or a house loses power | [Keep independent copies and repair them](storage.md#what-the-network-can-account-for). | What survives, how often a whole question stays answerable, and the time and bytes to restore protection. |
| A question costs too much to run locally | [Compute where the evidence lives](queries.md#one-answer-from-many-peers). | Fewer intermediate bytes, less time or a larger exact question completed within each computer’s limits. |
| Several people need the same data | [Use other holders and reuse work](queries.md#more-than-one-investigation). | More simultaneous answers, fewer repeated scans and no new fetch for a question the corpus already covers. |
| A computer has little space or upload capacity | [Bound its contribution](peers.md#sharing-capacity) and give it work that fits. | Useful work completed without exhausting the computer or blocking local reads. |

A good peer for one operation may be a poor choice for another. Three laptops on one home connection add computing power, but may share one public address and all go offline together. [Suggest a workload](https://github.com/ekkuleivonen/open-web-corpus/discussions/254) that would change a choice above.

## What travels over Iroh?

**Proposed exchanges over Iroh.** Once we know what to distribute, choose the [transport tools](../network/iroh.md) by what crosses between peers and what must survive a lost reply. A single feature may need several different exchanges.

| What travels | Try first | What OWC has to establish |
|---|---|---|
| A request and a decision | [A bounded Iroh stream or irpc](../network/iroh.md#ask-one-peer). | Permission and resources for this operation. After a lost reply, find one saved crawl or one verified copy. |
| Progress and changes | [Direct updates, Gossip for disposable news, Docs for catching up](../network/iroh.md#tell-interested-peers-or-catch-up-later). | Who may fetch next, what work remains and whether the inventory is complete. |
| The signed record and document | [A stream or Blobs](../network/iroh.md#move-evidence). Compare [stream affinity](../network/iroh.md#keep-a-large-transfer-off-a-relay) when relay cost matters. | Keep the original signature. Verify and store before counting a copy. |
| Query inputs and results | [DataFusion work and Arrow batches over Iroh](../network/iroh.md#execute-a-query). | Exact coverage of one corpus snapshot, with positive completion for every required input. |

The [first demonstration](https://github.com/ekkuleivonen/open-web-corpus/issues/7) ends with **local** SQL on the returned copy. It needs [permission](networking.md#permission-to-do-work) on two trusted computers. Establish [who may act for whom](admin.md) before inviting other people. Do not make a membership service or a survey of peers a condition of trying the first exchange.

## Find a topic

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

## How choices are marked

- **Decided**: a settled choice of the project.
- **Proposed**: our current design choice. Change it if testing finds something better.
- **Open**: not yet solved. Open questions are in the project's [discussions](https://github.com/ekkuleivonen/open-web-corpus/discussions/categories/q-a), and each stage's "scope and exit test" issue lists the ones it needs settled.

These marks describe whether a design choice is settled, not whether it is implemented.

Named technologies are proposed starting points, not commitments, unless a decision names one.

## Parts list

The numbers let issues refer to components. They do not prescribe a build order. “Reuse” means an existing open-source component; “Build” means OWC-specific work.

The current roadmap and implementation progress live in GitHub [milestones](https://github.com/ekkuleivonen/open-web-corpus/milestones) and issues. Each stage’s “scope and exit test” issue defines what finishes it.

| # | Part | Topic | Reuse or build |
|---:|---|---|---|
| 1 | Saved real responses ([`testdata/`](../../testdata/README.md)), a [test server](../../testserver/README.md) that imitates slow, broken and hostile sites, and a [test world](../../testworld/README.md) that puts it on a fake internet with peers behind a home router | [crawling](crawling.md) | Build |
| 2 | Fetcher with rate limits, refusals and the text check | [crawling](crawling.md) | Build on an HTTP library |
| 3 | Crawls of address patterns, with limits | [crawling](crawling.md) | Build |
| 4 | Store: signed captures, documents and locally built rows | [storage](storage.md) | Build on Parquet |
| 5 | Peer key and signed capture records | [peers](peers.md) | Ed25519 and OWC record format |
| 6 | Deterministic parsers to rows: HTML and XML to `dom` and `links`, JSON and the JSON inside pages to `json`, CSV and TSV to `csv`, and the whole text of every kept capture in `documents` | [storage](storage.md) | Build on html5ever (an HTML parsing library) and xmlparser (which splits XML into its pieces). The rules of XML and the readers for JSON and CSV are our own |
| 7 | SQL engine with the corpus tables | [queries](queries.md) | Build on DataFusion |
| 8 | Command line: SQL, crawl requests, running the peer | [cli](cli.md) | Build |
| 9 | Installers and update notice | [cli](cli.md) | Build |
| 10 | Browser rendering | [crawling](crawling.md) | Reuse an installed browser |
| 11 | Desktop app: a window over the control socket | [gui](gui.md) | Build on Tauri |
| 12 | Connect trusted peers, authorise work and recover contact | [networking](networking.md) | Iroh and local permission checks |
| 13 | Later, by demand: helper functions, search, an agent interface, a mobile app. See the project's discussions. | [project](project.md) | Build |
| 14 | Resource limits and acceptance of work | [peers](peers.md) | Build on existing limits |
| 15 | Ask a peer to crawl and keep a verifiable copy | [crawling](crawling.md), [storage](storage.md) | Iroh exchanges and existing crawler and store |
| 16 | Inventory, protection and repair | [storage](storage.md) | Evaluate Docs and Blobs; build accounting |
| 17 | Share crawl progress and a site’s allowance | [crawling](crawling.md) | Build |
| 18 | One exact answer across peers | [queries](queries.md) | DataFusion, Arrow and Iroh; build snapshot and coverage checks |
| 19 | Member identity, shared policy and authority | [admin](admin.md), [removal](removal.md) | Build only the rules the community needs |
