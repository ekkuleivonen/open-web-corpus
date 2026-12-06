# Contributing to Open Web Corpus

Thank you for looking. OWC is at the design stage: there is no code yet, only the [README](README.md) and the documents in [`docs/`](docs/).

## What helps most right now

- **Poke holes in the design.** Read the [overview](docs/overview.md) and the [architecture](docs/architecture.md), and open an issue for anything that is wrong, contradictory, or would not work.
- **Take on an open question.** The architecture lists them in section 9, with the stage that needs each one settled.
- **Tell us about prior work.** If something here has been tried before, say where, and how it went.

## How to raise something

Open an issue. There are four templates: a problem in the design, a proposal, a bug and a task. A blank issue is fine too. Small fixes to wording are welcome as pull requests. Keep the other documents in step when you change one. If you use an AI agent, point it at [AGENTS.md](AGENTS.md).

## How work is tracked

In GitHub issues. Each piece of work is a task issue that names its roadmap stage and says what "done" means. A stage is finished when its exit test in the [roadmap](docs/roadmap.md) passes.

## How decisions are made

The [architecture](docs/architecture.md) marks each choice as **Decided**, **Proposed** or **Open**.

- **Decided** choices are settled. The [roadmap](docs/roadmap.md), section 5, lists them. You are welcome to argue with one, but expect it to need a strong case.
- **Proposed** choices are the current best guess. Better ideas are wanted.
- **Open** questions are unsolved.

Today the maintainer has the final say. That is meant to fade as contributors join.

## How the documents are written

In plain words, for a reader meeting the project for the first time. Short sentences, defined terms, no jargon where an ordinary word will do. New terms go in the [glossary](docs/glossary.md).

One habit worth knowing: a mechanism that guards against a misuse nobody has seen yet is named in the documents and not built. Proposals that remove or simplify something are valued over ones that add.

## Code

Code will follow the [roadmap](docs/roadmap.md), starting with a single peer that crawls one site. The proposed language is Rust. This section will grow when there is something to build against.

## Licence

OWC is released under the [MIT licence](LICENSE). By contributing, you agree that your contributions are released under it too.
