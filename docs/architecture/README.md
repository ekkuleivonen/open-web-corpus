# Open Web Corpus: Architecture

*This is the design reference, including planned features. For working features, see the [README](../../README.md) and [getting started](../getting-started.md). For operation, see [running a peer](../running-a-peer.md). Read the [overview](../overview.md) first. Terms are defined in the [glossary](../glossary.md), the settled choices are in [decisions](../decisions/README.md), and the tables are in the [schema](../schema.md).*

The design is split by area of work. Each file starts with a one-line summary and the decisions it rests on, so you can open only the areas your task touches.

| Topic | What it covers |
|---|---|
| [project](project.md) | The design rules, the licence, and what is left out on purpose |
| [peers](peers.md) | What a peer is, whose it is, the two kinds of peer, and what each one holds |
| [admin](admin.md) | A network's configuration, its admins and owners, and how members join and are removed |
| [networking](networking.md) | How peers connect, and what others can see of you |
| [crawling](crawling.md) | Crawl requests, patterns, crawls, which sites a peer works on, librarians, leases, rate limits and quorum |
| [storage](storage.md) | Captures, text only, parts, segments, copies, repair, and running full |
| [queries](queries.md) | The tables, SQL, how a query is spread across peers, and its limits |
| [removal](removal.md) | An admin's removal, what is deleted, the trace that stays, and the blacklist |
| [cli](cli.md) | The commands a member and an admin type |
| [gui](gui.md) | The desktop app, and how it talks to a peer |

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
| 5 | Peer key and signing | [peers](peers.md) | Build | S1 |
| 6 | Deterministic parsers to rows: HTML and XML to `dom` and `links`, JSON and the JSON inside pages to `json`, CSV and TSV to `csv`, and the whole text of every kept capture in `documents` | [storage](storage.md) | Build on html5ever (an HTML parsing library) and xmlparser (which splits XML into its pieces). The rules of XML and the readers for JSON and CSV are our own | S2 |
| 7 | SQL engine with the corpus tables | [queries](queries.md) | Build on DataFusion | S2 |
| 8 | Command line: SQL, crawl requests, settings | [cli](cli.md) | Build | S2 |
| 9 | Direct connections between peers: making a peer open, and open lines for those that are not | [networking](networking.md) | Build on libp2p | N1a |
| 10 | Network record, member list, member keys, member ids and membership passes | [admin](admin.md) | Build | N1a |
| 11 | Crawl request notes, shelves and their librarians, and the frontier, boards and leases of each site | [crawling](crawling.md) | Build | N1a |
| 12 | The two rate limits across peers | [crawling](crawling.md) | Build | N1a |
| 13 | Parts and segments, placement, two holders before a capture is confirmed, copies in pieces, topping up and repair | [storage](storage.md) | Build | N1a |
| 14 | Distributed queries: work at holders, merging at the asking peer | [queries](queries.md) | Build on DataFusion | N1b |
| 15 | Network tables: members, peers, crawl requests, leases | [queries](queries.md) | Build | N1a |
| 16 | Resource announcement and limits; how each peer can be reached; each peer's announcement; watchers measuring time online, the list of reliable peers that every peer works out from the ranking it holds and their notes, and moving chores when it changes | [peers](peers.md) | Build | N1a |
| 17 | Site minimum; adding a member's second peer with a one-time code | [crawling](crawling.md) | Build | N2 |
| 18 | Removals by admins, and the blacklist | [removal](removal.md) | Build | N2 |
| 19 | Installers and update notice | [cli](cli.md) | Build | N2 |
| 20 | Access requests, the `owc member` admin commands, and admins and owners | [admin](admin.md) | Build | N2 |
| 21 | Browser rendering as a network capability | [crawling](crawling.md) | Reuse an installed browser | SX |
| 22 | Later, by demand: helper functions, search, an agent interface, a mobile app. See the project's discussions. | [project](project.md) | Build | Later |
| 23 | Desktop app: a window over the control socket | [gui](gui.md) | Build on Tauri | Later |
