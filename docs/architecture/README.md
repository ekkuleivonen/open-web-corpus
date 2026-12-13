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
