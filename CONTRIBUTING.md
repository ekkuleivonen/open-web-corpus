# Contributing to Open Web Corpus

Thank you for looking. OWC is at the design stage: the first parts of the program are built, and the network is not. There is the [README](README.md), the documents in [`docs/`](docs/), and a [test server](testserver/README.md) and a [test world](testworld/README.md) to build against.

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
| What would using the planned network look like? | Mock session |
| What does a term mean? | Glossary |
| What does a table or column contain? | Schema |
| How do the parts work together? | Architecture |
| What was decided and why? | Decisions |
| How do I contribute and choose the right checks? | This guide |
| How do I use a particular test tool? | Its own README |
| Where should a coding agent look, and what rules apply? | `AGENTS.md` |
| What work is planned or complete? | GitHub milestones and issues |

Edit decisions for clarity as the design evolves. Preserve their substance and reasoning, including failed approaches that explain the choice. Keep reversed decisions and identify what replaced them. Keep measurements with the conditions under which they were made. Remove obsolete progress notes and inventories that repeat the code. If the implementation and a settled decision disagree, report the difference rather than silently changing the design.

## Code

Code follows the [milestones](https://github.com/ekkuleivonen/open-web-corpus/milestones), starting with a single peer that crawls one site. It is written in Rust, as one Cargo workspace: one crate per part in `crates/`, and the program itself in `crates/owc`, kept thin. `make test` runs the Rust tests and the test server's tests, and `make lint` checks formatting and runs clippy. Both run on every push. `make slow-test` runs the tests too slow for every push, such as a crawl of the 100,000-page test host, and CI runs it nightly when `main` has changed.

**What you need.** Rust, which `rustup` installs at the version `rust-toolchain.toml` names; [cargo-nextest](https://nexte.st), which runs the Rust tests side by side; `make`; Python 3, for the test server that the Rust tests start (`PYTHON=…` names another one, for `make` and for those tests alike); and `tar`, which unpacks the saved responses. On Linux and macOS, building also needs a C++ compiler, with which raft-rs, the library `crates/catalogue` uses, builds its own `protoc`. `make world-test` also needs Docker. The [desktop app](docs/architecture/gui.md) in `desktop/` also needs Node.js, and is checked with `make desktop-lint`.

Every saved response must give the same rows on every system and with every build, so a fingerprint of its rows, or of the reason it has none, is kept in `crates/parse/fingerprints.txt`, beside the parser version and what the parsers are built with. When a change makes any of it differ, the tests fail until the parser version is raised and `make fingerprints` writes the file again ([decision 46](docs/decisions/046-one-parser-version.md)). CI checks the fingerprints, and that the memory and time limits stop a parse, on Linux with every pull request, and on macOS and Windows nightly.

The first thing built is the [test server](testserver/README.md), which the fetcher and the crawl are tested against. It is test tooling, written in Python with the standard library only. Its tests should pass before and after any change to it.

The [test world](testworld/README.md) runs the real `owc` behind a home router on a fake internet, in Docker. `make world-up` starts one to act on by hand, and `make world-test` runs the tests of the program as shipped. They run on every push too. It is test tooling too, in Python with the standard library only.

Code has no comments and no docstrings. A comment often puts off work that should be done now, and it goes stale when the code changes. Code that needs one to be understood should be made easier to read, or the missing explanation belongs in the documents. The exception is a docstring the program uses, such as the one the test server's `--help` prints.

Tests follow the same thinking. Each one must be able to catch a mistake that no other test catches: name the mistake before writing the test. A test that only repeats a setting, tests a library rather than our code, or checks again what a faster test already checks is removed.

## Licence

OWC is released under the [MIT licence](LICENSE). By contributing, you agree that your contributions are released under it too.
