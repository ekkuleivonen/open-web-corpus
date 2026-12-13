# AGENTS.md

Read [CONTRIBUTING.md](CONTRIBUTING.md) for contributor paths, documentation conventions and checks. Start with the [overview](docs/overview.md), then open only the architecture topics and decisions your task touches.

## Designing a feature

Follow [decision 81](docs/decisions/081-sharing-work.md) in this order:

1. **What should a person be able to do?** Trace a request, result and failure through the [working peer](docs/getting-started.md). Start at the command line, desktop app or SQL tables. If the interface is missing, describe the intended behaviour and mark it as planned.
2. **How would distributing work or storage improve it?** Name the constraint, the [gain to test](docs/architecture/README.md#what-should-improve-with-more-peers), the cost and what must stay correct. Keep local work local when sharing would not help. Existing proposals are alternatives to test, not constraints on the answer.
3. **How should the peers communicate?** For each necessary exchange, check [Iroh’s tools](docs/network/iroh.md) and [our integration](docs/architecture/networking.md). Use [Iroh for transport](docs/decisions/082-iroh-transport.md). OWC chooses where work goes, who can do it and what counts as complete.

## Where to look

- [README.md](README.md): what works today; [getting started](docs/getting-started.md): installation and a first query; [running a peer](docs/running-a-peer.md): operating it.
- [Architecture](docs/architecture/README.md): design by topic and numbered component reference. [Decisions](docs/decisions/README.md): settled choices, grouped by the same topics. Read the index before proposing a change.
- [Schema](docs/schema.md): tables and columns. [Glossary](docs/glossary.md): terms to use.
- [Network requirements](docs/network/requirements.md): outcomes and guarantees. [Facts](docs/network/facts.md): constraints on connections and tests. Read both before designing shared work.
- GitHub milestones and issues: roadmap and implementation progress. Discussions: ideas and unresolved questions.

## Code map

The Rust program is one Cargo workspace in `crates/`. The desktop app has its own workspace.

| Crate | Responsibility |
|---|---|
| `owc` | Program entry points, running peer and integration; keep it thin |
| `address` | Public-address checks, sites and suffixes shared by fetching and queries |
| `keys` | The peer key and capture signatures |
| `fetcher`, `crawl`, `store` | Fetching, single-peer crawls and capture storage |
| `parse`, `query`, `flagger` | Repeatable parsing, DataFusion SQL and capture flags |
| `control` | Local control protocol, data-folder discovery and network selection |
| `diary` | Bounded event files written on a separate thread |

- `desktop/`: Tauri, React and shadcn/ui; Rust calls `control`.
- `testserver/`: hostile and saved-response HTTP fixtures; `testdata/`: saved public-web responses. Each has its own README. `crates/test_server.rs` and `crates/saved_responses.rs` share them across Rust tests.
- `testworld/`: peers behind home routers on a fake internet in Docker; see its README for commands.
- `site/`: website and installer. `.github/workflows/`: authoritative CI triggers and jobs.

## Constraints worth finding first

- The [requirements](docs/network/requirements.md) and [facts](docs/network/facts.md) are the only starting material from the first network. Do not read the git tag `network-v1`, the withdrawn decisions or the history of the old network code to design or build the new network, and do not give them to reviewers ([decision 78](docs/decisions/078-the-network-starts-again.md)).
- One peer works today. Sharing is planned. Check release sources and defaults; distinguish source evidence from runtime tests. Do not use superseded discussions as design input. Check identity, permission for the operation and capacity from the first exchange. Human membership and availability estimates are not prerequisites for useful work on explicitly trusted computers.
- [Test our integration](docs/architecture/networking.md#what-to-test), not Iroh’s internals. Replay supplied times and outcomes for OWC logic. Reserve Docker for what needs the shipped program. Agree error and cost bounds before implementing availability estimates.
- Parsing runs in a separate process under memory and time limits. Tests use `owc-parse`; the running program starts itself as that process.
- Row building runs outside the store lock. Queries hold one snapshot and reader guards across tables and workers; delete sealed open files and pieces only after readers that could see them finish.
- `crates/parse/fingerprints.txt` records saved-response parser fingerprints, including the parser version and dependencies. For an intentional change, raise `PARSER_VERSION` in `crates/parse/src/lib.rs` and run `make fingerprints`. Review changes to `crates/flagger/flags.txt`, raise `FLAGGER_VERSION` in `crates/flagger/src/lib.rs`, then run `make flags`. Every flagging rule must flag a saved response. After intentional query-column changes, run `make query-answers`.

Choose checks from [CONTRIBUTING.md](CONTRIBUTING.md#choose-checks). Useful commands include `make test`, `make lint`, `make fingerprint-test`, `make slow-test`, `make world-test`, `make desktop-dev`, `make desktop-build` and `make desktop-lint`. `make test` does not run the Docker test world.

## How we work

- **Decisions come first.** Check the decision index before proposing a change. When the maintainer settles or reverses something with you, add or edit that decision's file and its line in the index, and bring the other documents in step. Otherwise, raise it in a discussion.
- **A question becomes work when it can be built.** Ideas and open questions start as discussions. Once one is settled, its answer goes into the documents, and anything to build becomes an issue.
- **Close the loop.** When a task is done, close its issue and tick the line it passes in the stage's exit test. When a question is settled, say so in its discussion. Link replacements when closing superseded work; do not tick unbuilt outcomes. When a pull request is merged, switch to `main`, pull, and delete the branch locally, and its worktree too if you made one. GitHub deletes the branch on its side.
- **Simpler wins.** We would sooner remove or narrow something than add to it. A problem nobody has seen yet gets named, not solved.
- **Greenfield.** Nobody is running OWC yet. Change on-disk layouts, wire formats and schemas directly instead of carrying backward-compatibility layers or migration code, and keep the documents in step.
- **The documents are one design.** A change in one usually means a change in the others, and in the glossary. A change to a table belongs in the schema.
- **One word per thing.** Use the glossary's heading for a thing, and none of the words listed under it. A new term goes into the glossary first.
- **Topics tie things together.** The architecture files, the decisions, and the labels on issues and discussions use the same topic names.
- **Plain words.** Write for someone meeting the project for the first time.
- **No comments in code.** Do not write comments or docstrings anywhere: not in code, tests, the Makefile or configuration files. A comment is often a way to put off work: a note about a limit, a shortcut or something to fix later. Do the work instead. Comments also go stale when the code changes and they do not. And if code needs a comment to be understood, either the code is hard to read, so rename, split or simplify it until it reads on its own, or the documentation is missing, so put it in the documents. The one exception is a docstring the program itself uses, such as the text a library turns into help or API documentation.
- **Every test must be able to catch a bug.** A test earns its place only if it would fail on a mistake no other test catches. Before writing one, name that mistake; if you cannot, do not write the test. In particular, do not write tests that repeat a constant or a setting back to itself, test a library instead of our own code, check what another test already checks (keep the fastest test that catches the mistake), or describe how something behaves without being able to fail when it breaks. For a test that guards something important, such as a safety check or a limit, break the code on purpose and watch the test fail. When you change a file's tests, remove any that no longer pass this rule.
