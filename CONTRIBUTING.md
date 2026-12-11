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

In plain words, for a reader meeting the project for the first time. Short sentences, defined terms, no jargon where an ordinary word will do. Each thing has one word, the heading it has in the [glossary](docs/glossary.md). New terms go there first.

One habit worth knowing: a mechanism that guards against a misuse nobody has seen yet is named in the documents and not built. Proposals that remove or simplify something are valued over ones that add.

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
