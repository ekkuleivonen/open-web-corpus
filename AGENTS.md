# AGENTS.md

Open Web Corpus is at the design stage. The repository holds the design documents, the first test tooling, and the skeleton of the program.

## Where things are

The design is in the repository:

- `README.md`: what the project is, for a newcomer.
- `docs/overview.md`: the idea, the commitments and the hard parts. Start here.
- `docs/architecture/`: the design, one file per topic: project, peers, admin, networking, crawling, storage, queries, removal, cli. Its `README.md` is the index, with the numbered parts list. Each file marks its choices as decided, proposed or open. Open only the topics your task touches.
- `docs/schema.md`: the tables a member can query, column by column.
- `docs/decisions/`: the choices that are settled, one small file each. Its `README.md` is the index, grouped by the same topics. Each file's front matter has a one-line summary. Open only the decisions your task touches.
- `docs/glossary.md`: every term, with what it is, what it is not, and the other words it replaces.
- `docs/mock-session.md`: what using it would look like.
- `CONTRIBUTING.md`: where things go, and how the documents are written.

The program is in Rust, one Cargo workspace:

- `crates/`: one crate per part. `owc` is the program itself. `address` holds the shared public-address check used by `fetcher` and `net`, and the rule for a host's site and suffix used by `fetcher` and `query`. `membership` holds the peer key and member key, signed network records, member approvals, member removals, access requests, membership passes, transition and fork validation, and on-disk membership state of stage N1a. `fetcher`, `crawl` and `store` are the parts of stage S1, all built. A running peer builds rows through the parse program, on a thread of its own outside the store lock: piece folders of up to 64 new captures as `store` tells it each capture is written, then each sealed segment's rows folder, merged from its pieces with only the rest parsed, and the missing and out-of-date ones. Every query takes one snapshot of segments, pieces and open files, and holds a reader guard in every table and worker; the builder deletes a sealed open file and its pieces only once no query that could see them is running. `control` holds the versioned local control protocol between a running peer (`owc peer start` / `owc peer run`) and commands (`owc status`, `owc crawl`, `owc sql`, `owc peer stop`, `owc peer join`, `owc network create`, `owc network show`, `owc network edit`, `owc network list`, `owc network use`, `owc member requests/approve/remove/make-admin/remove-admin/make-owner/step-down`), plus local open-line diagnostic commands driven by `testworld`, and the rules for finding the data folder and the selected network. `parse` holds the parsers of stage S2, and the parse of one document in a process of its own under the memory and time limits; `owc` starts itself as that process, and the tests start the small `owc-parse` program, which `make test` builds. `query` holds the SQL engine of stage S2, on DataFusion: `captures` is one list of columns, each worked out from what the store keeps when it is read, `pages` is a view over it written in SQL, `documents` pairs each segment's or open file's rows with its kept document bytes, reading each source once, when `text` is asked for, `dom` streams a few segments at a time and cuts each node's `text` from the page's text as it is read, `links`, `json` and `csv` stream from each segment's rows folder and each piece folder, `hosts` is a view over `captures`, `pages` and `links` written in SQL, and only questions are answered, under the three limits of decision 58: half of the memory the peer offers, 2 minutes, and 80 MiB of answer. `make query-answers` writes `crates/query/answers.txt` again after a column changes on purpose. `flagger` holds the flagger of decision 59: its rules, and the flags of a capture record that `captures` reads. `net` holds the QUIC peer-to-peer transport, router port mapping, reachability checks (`open`, `easy`, `hard`), open-line protocol (keeping lines, small messages, direct call-backs, and simultaneous dial), membership-pass authentication, newcomer access requests, and bounded shared-state sync of stage N1a. `crates/test_server.rs` starts the test server for the Rust tests of every crate, and `crates/saved_responses.rs` reads the saved responses of `testdata/` for them.
- `desktop/`: the desktop app, outside the Cargo workspace: Tauri with Vite, React and shadcn/ui. Its Rust calls `crates/control`. `make desktop-dev` runs it with hot reload, `make desktop-build` builds an installer, and `make desktop-lint` checks it. It needs Node.js, and CI checks it on macOS when `desktop/` or `crates/control` changes.
- `make test` runs the Rust tests and the test server's tests. `make lint` checks formatting and runs clippy. `make slow-test` runs the tests too slow for every push, such as a crawl of the 100,000-page test host; CI runs them nightly when `main` has changed. Pull requests that change only documents or only `desktop/` skip the tests.
- `make world-test` runs the tests of the program as shipped, in the test world. They need Docker, and `make test` does not.
- `crates/parse/fingerprints.txt` keeps a fingerprint of how every saved response is parsed, its rows or the reason it has none, with the parser version, the toolchain and every library the parsers pull in. A test fails when any of it changes: raise `PARSER_VERSION` in `crates/parse/src/lib.rs`, then `make fingerprints` writes the file again. `make fingerprint-test` runs that test and the tests of the two limits on a parse. CI runs them on Linux with every pull request, and on macOS and Windows nightly when `main` has changed.
- `crates/flagger/flags.txt` keeps the flags the flagger gives every saved response, with the flagger version. A test fails when any of them changes: read each change, raise `FLAGGER_VERSION` in `crates/flagger/src/lib.rs`, then `make flags` writes the file again. Another test fails when a rule flags no saved response.

The test tooling is next to it:

- `testserver/`: a test server that imitates slow, broken and hostile sites and replays saved real responses. Its `README.md` lists every host and path.
- `testworld/`: a test world. It runs the test server, a home router and peers with the real `owc` on a fake internet in Docker, to act on by hand with `make world-up` and to test in. Its `README.md` lists every command.
- `testdata/`: real responses from the public web, one compressed batch at a time. Its `README.md` describes the layout.

The plan is on GitHub:

- Milestones are the roadmap: one per stage, in the order S1, S2, N1a, N1b, N2, SX. Work after them is chosen by measurement and tracked as issues. Each has a "scope and exit test" issue that lists what is built, the test that ends the stage, and the open questions it needs settled.
- Issues are work that can be done now.
- Discussions are everything that is not ready to build: ideas, and open questions about the design.

## How we work

- **Decisions come first.** Check the decision index before proposing a change. When the maintainer settles or reverses something with you, add or edit that decision's file and its line in the index, and bring the other documents in step. Otherwise, raise it in a discussion.
- **A question becomes work when it can be built.** Ideas and open questions start as discussions. Once one is settled, its answer goes into the documents, and anything to build becomes an issue.
- **Close the loop.** When a task is done, close its issue and tick the line it passes in the stage's exit test. When a question is settled, say so in its discussion. When a pull request is merged, switch to `main`, pull, and delete the branch locally, and its worktree too if you made one. GitHub deletes the branch on its side.
- **Simpler wins.** We would sooner remove or narrow something than add to it. A problem nobody has seen yet gets named, not solved.
- **Greenfield.** Nobody is running OWC yet. Change on-disk layouts, wire formats and schemas directly instead of carrying backward-compatibility layers or migration code, and keep the documents in step.
- **The documents are one design.** A change in one usually means a change in the others, and in the glossary. A change to a table belongs in the schema.
- **One word per thing.** Use the glossary's heading for a thing, and none of the words listed under it. A new term goes into the glossary first.
- **Topics tie things together.** The architecture files, the decisions, and the labels on issues and discussions use the same topic names.
- **Plain words.** Write for someone meeting the project for the first time.
- **No comments in code.** Do not write comments or docstrings anywhere: not in code, tests, the Makefile or configuration files. A comment is often a way to put off work: a note about a limit, a shortcut or something to fix later. Do the work instead. Comments also go stale when the code changes and they do not. And if code needs a comment to be understood, either the code is hard to read, so rename, split or simplify it until it reads on its own, or the documentation is missing, so put it in the documents. The one exception is a docstring the program itself uses, such as the text a library turns into help or API documentation.
- **Every test must be able to catch a bug.** A test earns its place only if it would fail on a mistake no other test catches. Before writing one, name that mistake; if you cannot, do not write the test. In particular, do not write tests that repeat a constant or a setting back to itself, test a library instead of our own code, check what another test already checks (keep the fastest test that catches the mistake), or describe how something behaves without being able to fail when it breaks. For a test that guards something important, such as a safety check or a limit, break the code on purpose and watch the test fail. When you change a file's tests, remove any that no longer pass this rule.
