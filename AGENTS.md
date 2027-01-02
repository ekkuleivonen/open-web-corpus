# Working on Open Web Corpus

Read the [principles](docs/principles.md) first. Work on one user outcome at a time. The same process applies to working features and new ones, on one computer or many. Read these when you need them:

- Before changing code: the [engineering rules and checks](CONTRIBUTING.md#code).
- Before proposing or changing behaviour: [how we decide what to build](CONTRIBUTING.md#how-we-decide-what-to-build) and the [list of things people want to do](docs/overview.md).
- Before naming anything: the [glossary](docs/glossary.md). Use its terms and meanings everywhere, including code identifiers, tests, SQL, user interfaces, documentation, issues and discussions. If a concept has no term, add one with its definition before using it anywhere else.

## Check your work

- Rust: `make test`, then `make lint`. Desktop: `make desktop-lint`.
- Some Rust tests: `make test-one T='test(part_of_a_name)'`. One desktop test file: `make desktop-test T=browse-sql`.
- Use these instead of `cargo test`, `npm test` or `unittest discover`, which miss settings, skip tests or contact public servers.
- `make world-test TEST=part_of_a_name` builds OWC and starts Docker.
- The first build in a new worktree takes several minutes and about 12 GB.
- For anything else, see [which checks each change needs](CONTRIBUTING.md#choose-checks).

## Before there is an issue

Start with one real example, not the repository layout. Answer these questions with the maintainer in the current conversation:

1. What do we want people to do?
2. How would one, a few or many extra peers help?
3. Which existing tools already solve the underlying problems?
4. What is left that only OWC needs to implement?

For question 2, consider the same action alone, then with 1, 3 and 100 extra peers available. Use other sizes if they reveal a useful difference. At each size, name the gain, the cost, what must stay true and how many peers should actually help. A two-peer test is fine. Don’t assume the work always belongs to a pair.

Make the first proposal without reading the implementation, old plans or decision history. Check current upstream sources. For an independent design, give the designer only the user story, real examples, constraints and access to upstream sources. If you already know the code, say so rather than presenting the proposal as independent. Do not use `network-v1`, withdrawn decisions, old network code or superseded discussions as design inputs, including for reviewers.

Then compare with the working behaviour, tests and relevant code. Name what to remove and what earns its place. Explain the choices in plain words. Don’t open issues or discussions for the rest of the list.

Wait for the maintainer to agree on the four answers. If there’s work to do, open **one** implementation issue. If you used a GitHub discussion, close it with a link to the issue or the answer. Mark superseded discussions as outdated.

## With an agreed issue

- Read its four answers, removals and acceptance example. If they’re missing, ask the maintainer before starting. A bug report can be filed immediately; it isn’t a decision about how to fix it.
- Implement in small, independently checkable pieces. Delete replaced paths, obsolete tests and unused dependencies as you go. Don’t keep compatibility layers for their own sake. Protect real user data.
- Follow the [engineering rules and checks](CONTRIBUTING.md#code). No comments or docstrings except text the program uses. Keep the user guides and SQL reference accurate.
- If evidence changes an answer, stop and revisit it with the maintainer. Update the issue rather than writing a second plan.
- Show the result and a failure, what was removed, what a library now does and why any custom machinery remains. Close only after the agreed checks pass. Then choose the next outcome with the maintainer.

After a merge, update `main` and remove the merged local branch and any worktree you created when safe. Never discard unrelated work.

## Reviewing

- A finding blocks only if this change causes it or makes it worse, and it affects ordinary use or can lose the last copy of a page. Say how it happens and how likely it is.
- Nobody uses OWC yet. We are preparing for open networks, so hostile peers matter where an issue under [#620](https://github.com/ekkuleivonen/open-web-corpus/issues/620) says so. A question may miss about 1 in 100 captures.
- Group findings by cause. End with one verdict: merge, fix or change the approach.
- Suggest at most one simplification that doesn’t block. Prefer deleting something. Leave out wording and style unless they mislead someone.
- A second review checks only the fixes and what they broke.
- If the same promise breaks again, or a fix causes a new fault, stop patching. Tell the maintainer what assumption causes it and offer a simpler approach.

## The board and the ranking

For anything built on the [ranking design](docs/design/ranking.md):

- Follow the three [principles](docs/principles.md). They come before everything else, and when something is open or can fail, try them first.
- If you find code that departs from this, don’t copy it or add to it. Tell the maintainer.
- Most work is on the board and the ranking. Anything else is the exception, so say why before starting.
