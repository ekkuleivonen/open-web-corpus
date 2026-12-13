# Contributing to Open Web Corpus

Welcome. You can help by trying OWC, improving its explanations, testing the design or writing code. Start with the [README](README.md) for what works today, [getting started](docs/getting-started.md) to try it, or [running a peer](docs/running-a-peer.md) for operating it. The [overview](docs/overview.md) introduces the planned network.

## What helps most right now

- **Poke holes in the design.** Read the [overview](docs/overview.md) and the [architecture](docs/architecture/README.md), and open an issue for anything that is wrong, contradictory, or would not work.
- **Take on an open question.** They are in [discussions](https://github.com/ekkuleivonen/open-web-corpus/discussions/categories/q-a), and each stage's "scope and exit test" issue lists the ones it needs settled.
- **Tell us about prior work.** If something here has been tried before, say where, and how it went.

## Where things go

- **An idea or a question** goes to [discussions](https://github.com/ekkuleivonen/open-web-corpus/discussions). That includes open questions about the design. A discussion lets things be argued over without cluttering the task list. Once something is settled and there is something to build, it becomes an issue.
- **A piece of work** is an issue: something that can be done now and closed. That includes a problem in the design: say which document and section, what is wrong, and what you would change. There are templates for a task and a bug, and a blank issue is fine too.
- **The roadmap** is the list of [milestones](https://github.com/ekkuleivonen/open-web-corpus/milestones). Each stage is a milestone with its goal and its exit test, and a stage is finished when that test passes. No dates are given.
- **Decisions** live in the documents. A discussion can argue for a change, and [decisions](docs/decisions/README.md) is where it becomes settled.

Small fixes to wording are welcome as pull requests. Keep the other documents in step when you change one. If you use an AI agent, point it at [AGENTS.md](AGENTS.md).

## How decisions are made

The [architecture](docs/architecture/README.md) marks each choice as **Decided**, **Proposed** or **Open**.

- **Decided** choices are settled, and [decisions](docs/decisions/README.md) lists them. You are welcome to argue with one, but expect it to need a strong case.
- **Proposed** choices are the current best guess. Better ideas are wanted.
- **Open** questions are unsolved.

Today the maintainer has the final say. That is meant to fade as contributors join.

## How the documents are written

Start with what the reader wants to understand or do. Someone trying their first query should not have to learn how peers divide the work. Someone implementing that division needs to know exactly what happens when a peer stops answering.

Write for people. Use a conversational, inclusive voice on the website and in introductions. In the overview, say what we believe is worth building and why. In technical references, describe behaviour precisely. A networking document can assume familiarity with networking, but not with OWC’s design.

Use natural British English in prose. Keep the spelling of names, commands, code and quoted output. Name who does what. Prefer a familiar technical term to a roundabout explanation, and explain it the first time a newcomer needs it. Use the [glossary](docs/glossary.md) heading for each concept. Add new terms there first.

Use short, descriptive headings without trailing full stops. Break up long passages where the subject changes. Use numbered steps when order matters and tables when readers need to compare cases. Cut slogans and introductions or conclusions that repeat the text. If a sentence relies on a clever contrast, heavy emphasis or words like “powerful” or “seamless”, say what happens instead.

### What works and what is planned

The README says what people can use today. Getting started covers only working features. Check its instructions against the version people install. If something works only on `main`, say so. Label sample data and illustrative commands before readers encounter them.

The overview and architecture describe the design. They can use the present tense once that scope is clear. Track implementation progress in GitHub issues and milestones rather than throughout the design. **Decided**, **Proposed** and **Open** describe whether a choice is settled, not whether it works yet. Where a reference mixes available and planned features, mark the difference where readers make a choice.

### Limits and tradeoffs

State what happens, who it affects and what they can do about it. Put consequences people need to know before acting beside the action. Say what protections exist and what they do not cover. A remedy we might build later is not a protection today.

When a problem has not occurred, we name a possible remedy rather than build it. We welcome proposals that simplify the design or remove work.

Distinguish what the software requires from what a network’s owners choose. Explain the choice and its consequences so readers can decide whether a network suits them. Do not present a personal view or a particular network’s policy as a rule of the project.

### Where information belongs

Give each explanation one home. Summarise it elsewhere when the reader needs the context, and link to the details. If a rule changes, update its explanation and check the summaries.

| Reader’s question | Where to answer it |
|---|---|
| Why share web data? | Project website |
| What can I use today, and where do I start? | Root README |
| What is OWC trying to achieve, and what tradeoffs does that involve? | Overview |
| How do I install it and run my first query? | Getting started |
| What does running a peer involve? | Running a peer |
| What must the network do? | [Network requirements](docs/network/requirements.md) |
| What does a term mean? | Glossary |
| What does a table or column contain? | Schema |
| How do the parts work together? | Architecture |
| What was decided and why? | Decisions |
| How do I contribute and choose the right checks? | This guide |
| How do I use a particular test tool? | Its own README |
| Where should a coding agent look, and what rules apply? | `AGENTS.md` |
| What work is planned or complete? | GitHub milestones and issues |

Edit decisions for clarity as the design evolves. Preserve their substance and reasoning, including failed approaches that explain the choice. Keep reversed decisions and identify what replaced them. Keep measurements with the conditions under which they were made. Remove obsolete progress notes and inventories that repeat the code. If the implementation and a settled decision disagree, report the difference rather than silently changing the design.

## Working on the network

[Design from the feature people use](docs/decisions/081-sharing-work.md). In a proposal or pull request, answer these questions in order:

1. **What is someone trying to do?** Walk through the command, screen or SQL on one peer. What can the person tell from the result or error? If the interface is missing, show what you propose.
2. **How could sharing work or storage help?** Identify the [improvement](docs/architecture/README.md#what-should-improve-with-more-peers). Compare the same workload under the same rules. Name the cost, including coordination, and a case where more peers would not help. A small task can point to the feature it enables instead of running a benchmark.
3. **What must the peers exchange?** Say who sends what, what survives a restart and what a lost reply means. Check [Iroh’s tools](docs/network/iroh.md), release sources, examples and service defaults. Test the smallest choice that could change the design. Report source evidence separately from what you ran.

Read the [requirements](docs/network/requirements.md) and [facts](docs/network/facts.md) before designing shared work. [Decision 78](docs/decisions/078-the-network-starts-again.md) excludes `network-v1`, withdrawn decisions and old network code and history, including from review material. Do not use superseded discussions. Challenge proposals when a better way to serve the feature emerges. Keep the full requirements even if the first experiment is small.

Check permission and resource limits even on your own computers. Establish human authority before relying on it, not before trying a copy. Keep [open choices](docs/architecture/README.md#how-choices-are-marked) in discussions. File work with a demonstrable outcome for the current stage. Replacing a task does not pass an exit test.

## Code

Choose an issue with a checkable outcome. If you are unsure where to begin, describe your interest in a discussion. Read the relevant architecture topic and settled decisions before implementing it. In your pull request, explain the resulting behaviour, the checks you ran and any limits you could not verify.

Rust code lives in one Cargo workspace, with one crate per part in `crates/`. Keep the program entry point in `crates/owc` thin. [AGENTS.md](AGENTS.md) maps the crates and records constraints that are easy to miss. The desktop app in `desktop/` has a separate Rust workspace.

### Build tools

Install Rust through `rustup` using `rust-toolchain.toml`, [cargo-nextest](https://nexte.st), `make`, Python 3 and `tar`. Python runs the test server; `PYTHON=…` selects another interpreter for both `make` and the Rust tests. The test world needs Docker. Desktop development needs Node.js; see the [desktop architecture](docs/architecture/gui.md).

### Choose checks

Run checks that exercise the behaviour you changed. Explain any check you could not run. A documentation change needs a review of its claims, links and examples; it does not need a Rust build unless it changes instructions that need exercising.

| Change | Relevant checks |
|---|---|
| Rust behaviour | `make test` and `make lint`; while iterating, run the affected crate with `cargo nextest run -p owc-CRATE` |
| Test server | `python3 -m unittest discover -s testserver/tests -t .`, before and after the change |
| Parser or parser dependencies | `make fingerprint-test`; review changed rows, raise `PARSER_VERSION`, then `make fingerprints` for intentional changes ([decision 46](docs/decisions/046-one-parser-version.md)) |
| Flagger | Review saved-response flag changes, raise `FLAGGER_VERSION`, then `make flags`; every rule must flag a saved response |
| Query columns or answers | `make query-answers` after intentional changes; review the saved answers |
| Membership, recovery or peer evidence | Check the [OWC behaviour](docs/architecture/networking.md#what-to-test) locally. Supply time and events for repeatable histories; leave transport internals to Iroh. |
| Behaviour of the shipped program behind a router | `make world-test`; [testworld/README.md](testworld/README.md) also explains `make world-up` for manual work |
| Desktop or its control integration | `make desktop-lint`; `make desktop-dev` for interactive work and `make desktop-build` for an installer |
| Homepage download links or installer | `python3 -m unittest scripts.tests.test_install` |
| Slow or large-scale behaviour | `make slow-test` |

`make test` runs workspace tests with nextest, the test server tests and the Python script tests. It does not run the Docker test world. `make lint` checks version consistency, Rust formatting and clippy. Parser fingerprints record rows or the reason there are none, the parser version and its build dependencies; review the differences before regenerating them.

CI runs Rust lint, tests and the test world on pull requests and pushes to `main`, except changes confined to Markdown, `docs/`, `desktop/` or `site/`. Linux parser fingerprint and process-limit tests run with the Rust tests. Nightly checks run slow tests on Linux and fingerprint and process-limit tests on macOS and Windows when `main` has changed since the last successful nightly run; they can also be started manually. Desktop checks run on macOS for changes to the app, `crates/control`, and selected build files. Homepage and installer changes trigger the download tests. See [the workflows](.github/workflows/) for exact path filters.

### Engineering rules

Code has no comments or docstrings, including tests, Makefiles and configuration. Make code easier to read through names, structure and simplification; put missing explanations in the documents. The exception is a docstring the program uses, such as help or generated API documentation.

Every test must catch a mistake no other test catches. Name that mistake before writing it. Remove tests that repeat a setting, test a library rather than our code, or duplicate a faster test. When changing a file's tests, remove any that no longer meet this rule. For an important safety check or limit, deliberately break the code and watch the test fail.

Nobody runs OWC in production yet. Change layouts, schemas and wire formats directly rather than adding compatibility layers or migrations, and update the documents. Prefer simpler designs; name remedies for problems nobody has seen rather than building them.

When work is complete, close its issue and tick the stage exit-test line it passes. Record settled questions in their discussions and update the decision, index and related documents. After a pull request is merged, switch to `main`, pull, and remove its local branch and any worktree you made; GitHub deletes the remote branch.

## Licence

OWC is released under the [MIT licence](LICENSE). By contributing, you agree that your contributions are released under it too.
