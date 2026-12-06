# AGENTS.md

Open Web Corpus is at the design stage. The repository holds documents, and no code yet.

## Where things are

The design is in the repository:

- `README.md`: what the project is, for a newcomer.
- `docs/overview.md`: the idea, the commitments and the hard parts. Start here.
- `docs/architecture.md`: the design. It marks each choice as decided, proposed or open.
- `docs/schema.md`: the tables a member can query, column by column.
- `docs/decisions/`: the choices that are settled, one small file each. Its `README.md` is the index, with a one-line summary of every decision. Read the index, and open only the decisions your task touches.
- `docs/glossary.md`: every term, defined once.
- `docs/mock-session.md`: what using it would look like.
- `CONTRIBUTING.md`: where things go, and how the documents are written.

The plan is on GitHub:

- Milestones are the roadmap: one per stage, in the order S1, S2, N1a, N1b, N2, N3, SX, N4, N5. Each has a "scope and exit test" issue that lists what is built, the test that ends the stage, and the open questions it needs settled.
- Issues are work that can be done now.
- Discussions are everything that is not ready to build: ideas, and open questions about the design.

## How we work

- **Decisions come first.** Check the decision index before proposing a change. When the maintainer settles or reverses something with you, add or edit that decision's file and its line in the index, and bring the other documents in step. Otherwise, raise it in a discussion.
- **A question becomes work when it can be built.** Ideas and open questions start as discussions. Once one is settled, its answer goes into the documents, and anything to build becomes an issue.
- **Close the loop.** When a task is done, close its issue and tick the line it passes in the stage's exit test. When a question is settled, say so in its discussion.
- **Simpler wins.** We would sooner remove or narrow something than add to it. A problem nobody has seen yet gets named, not solved.
- **The documents are one design.** A change in one usually means a change in the others, and in the glossary. A change to a table belongs in the schema.
- **Plain words.** Write for someone meeting the project for the first time.
