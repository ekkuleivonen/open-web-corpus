# Contributing to Open Web Corpus

Tell us [what you want to do](https://github.com/ekkuleivonen/open-web-corpus/discussions/categories/ideas). A page, a question and what got in your way make a good start. If something already working broke, [report a bug](https://github.com/ekkuleivonen/open-web-corpus/issues/new/choose) with a small example. Leave out keys and private data.

## How we decide what to build

Pick **one** thing from [what people want to do](docs/overview.md) with the maintainer. The list isn’t a queue. A feature that works today can be the next one we rethink.

### Before opening an issue

Use the conversation you’re already in. If a public discussion helps, keep it to this one example. Don’t start design discussions for the rest of the list.

Answer four questions:

1. **What do we want people to do?** Give a real example. What would they ask, what would they get back and how would they know if something went wrong?
2. **How would one, a few or many extra peers help?** Walk through the same action alone, then with 1, 3 and 100 extra peers available. These are examples, not required test sizes. Choose other numbers if they show where things change. At each size, explain what becomes possible, what improves, what it costs and what must stay true. When do more peers stop helping? Sometimes the best choice is to work alone.
3. **Which existing tools already solve the underlying problems?** Start from scratch. Check maintained libraries and tools against the example, including Iroh and its companion tools where computers need to cooperate. Link the versions and evidence. Distinguish what you read from what you ran. Try the smallest experiment that could change the choice.
4. **What is left that only OWC needs to implement?** Name the specific behaviour the tools don’t provide. If a tool does the whole job, we may need only instructions or a deletion.

Make that first proposal before studying the current implementation. Then compare it with what works, including saved examples, failures and limits. Keep useful behaviour, not necessarily the code that produces it. Challenge requirements that prescribe a solution. A smaller OWC that relies on well-tested tools is the usual aim. Don’t trade correctness for fewer lines or count extra dependencies as progress.

### One issue, small changes

Once the maintainer agrees on the four answers, open **one implementation issue** if there’s work to do. Record the four answers, evidence, code and dependencies to remove, and how to prove the result. If nothing can go, explain why. Keep the reasoning there, not in separate design documents.

Close any GitHub discussion for this example with a link to the issue. If there’s nothing to build, close with the answer instead. Mark superseded discussions as **outdated**.

An implementer takes the issue one piece at a time. Each piece should demonstrate something, remove what it replaces and leave the program working. Keep a checklist on that issue, not a tree of future tickets. If a test or measurement changes the decision, revisit the four questions and update the issue before continuing.

Finish by repeating the example, including a failure. Report the costs, the old code removed, what the tools now do and what OWC still maintains. Update instructions for users. Close the issue when the result is demonstrated, then choose the next outcome. Close superseded plans as **not planned**, never as completed work.

## Code

Use plain British English. Keep instructions for people using the software separate from proposed behaviour. Distinguish releases from builds of `main`. Put table and column changes in the [SQL reference](docs/schema.md).

- No comments or docstrings in code, tests, build files or configuration. The exception is text the program itself uses, such as command help.
- Before adding a test, name a mistake no other test catches. Test our behaviour, not the library. For important limits and safety checks, deliberately break the protection, see the test fail and restore it. Remove redundant tests where you work.
- Every CLI feature goes through the control socket, so the CLI and the desktop see the same thing. Add the control request first. The exceptions are commands that must work when no peer is running, such as `network create`, `join`, `peer start` and `browser install`.
- Check permissions and resource limits before sharing work. Keep private control private. Don’t weaken public-address checks, site limits or evidence integrity. Make interrupted or incomplete work visible.

### Choose checks

Install Rust through `rustup` using `rust-toolchain.toml`, plus `cargo-nextest`, `make`, Python 3 and `tar`. The desktop app also needs Node.js and the system libraries for Tauri. On Linux, include WebKitGTK. The test world needs Docker. See [CI](.github/workflows/) for the jobs run on each change.

`make test`, `make slow-test` and `make desktop-lint` set `OWC_DIRECT_ONLY=1` for peer tests so they don’t contact n0’s relays and address lookup services. Set it yourself when running those tests directly with Cargo. `make` also installs the pinned browser into `target/browser` and sets `OWC_BROWSER_HOME` to it. Set that too for direct Cargo runs, and `OWC_TEST_CHECK_PAGES` to a local address for desktop tests, so no test peer contacts the real check pages. The isolated Docker world tests the default settings.

For short runs, set `OWC_TEST_SETTINGS` on each test peer before it starts. It takes a JSON object such as `{"max_age_seconds":8,"report_stay_up_seconds":24,"site_requests_per_second":1,"segment_archive_bytes":16384}`. `uptime_days` takes 30 numbers, the hours a peer was on during each of the last 30 days with yesterday last. The peer starts with that [uptime record](docs/glossary.md) and works out its reliability step from it. Omitted values keep the release settings. The site request limit can only go down. The values do not travel in invitations or change network membership. Set `"data_centre":true` on one peer to make it report a data-centre address. Set `"connection"` to `"direct"`, `"mixed"` or `"relayed"` to choose the connection it reports, and `"slow_disk"` to `true` or `false` to choose its disk level. The peer then doesn’t test its disk. `chunk_check_seconds` is how long a peer takes to read all its sealed chunks once, 30 days in a release.

To run some of the tests, give `make test-one` a [nextest filter](https://nexte.st/docs/filtersets/). It uses the same settings as `make test`:

```sh
make test-one T='test(part_of_a_name)'
make test-one T='package(=owc-query)'
make desktop-test T=browse-sql
```

Avoid `cargo test -p`. It misses these settings, and selecting one package can make Cargo build DataFusion a second time. The last command runs one file in `desktop/tests`. Without `OWC_TEST_PEER`, which `make` sets, those tests skip everything that needs a peer.

| Change | Checks |
|---|---|
| Documentation | Check examples and links. No Rust build for prose alone. |
| Rust | `make test` and `make lint`. |
| Parsing or flags | `make fingerprint-test` and the [saved responses](testdata/README.md). For intentional changes, raise the relevant version (for flagger rules, raise both `FLAGGER_VERSION` and `PARSER_VERSION` so indexed `captures` rows rebuild), run `make fingerprints` or `make flags` and review the differences. Every flagging rule must flag a saved response. |
| Query columns or expected answers | Check the saved answers without rewriting them: `cargo test --workspace --test answers`. Only run `make query-answers` for intentional changes, then review the differences. |
| [Test server](testserver/README.md) | `python3 -m unittest discover -s testserver/tests -t .` before and after changes. |
| Ranking | `make simulate` before and after. Compare where the data sits, how many peers a question asks and how many copies move when a reliable peer joins, leaves or drops a step and when the data grows. It also shows how much of the data six and forty laptops reach by day and at night. `make simulate PEERS="10 1000" SITES=2000` sets the sizes. A change to any ranking moves captures on every peer, so raise the version. |
| Time, recovery or scale | Supply times and events where possible. Wait for an observable result under a deadline, not a fixed sleep. `make slow-test` for slow cases. |
| Shipped program behind a home router | `make world-test` in the [test world](testworld/README.md). `make test` does not run Docker. |
| Desktop | `make desktop-dev` to run, `make desktop-lint` to check, `make desktop-build` for an installer. For intentional Browse SQL changes, run `OWC_WRITE_ANSWERS=1 node --test desktop/tests/browse-sql.test.cjs`, review the [split-holder queries](crates/owc/src/replication/tests/sealed/distributed/browse.sql) and run `make test`. |
| Website or installer | `python3 scripts/check_site.py` and `python3 -m unittest scripts.tests.test_install` |

The [homepage](site/public/index.html) runs directly from `site/public`. Edit the example in `site/public/preview/preview.js` and `preview.css`. `make desktop-lint` checks the example’s tiles against the desktop’s and runs its SQL on a temporary peer.

The [desktop logo](desktop/app-icon.svg) uses the letters OWC from Inter ExtraBold (SIL Open Font License).

The peer embeds [DB-IP Country Lite](https://db-ip.com/db/download/ip-to-country-lite) (IP Geolocation by DB-IP, [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/)). The checked-in MMDB is the unmodified December 2026 edition. `python3 scripts/refresh_country.py` downloads the current edition and checks the published checksum before replacing it. The release workflow runs it once for all targets.

The peer also embeds a [table of data-centre addresses](crates/owc/data-centres) made from OpenASN and the [notices](crates/owc/data-centres/NOTICES.md) that `owc notices` prints. [release.json](crates/owc/data-centres/release.json) pins the release and its hash, and builds use the checked-in table without a network. `make data-centres` makes the same table again. Before a release, run `make data-centres RELEASE=v2026.12.20` with the newest [dated OpenASN release](https://github.com/openasn/openasn/releases), check how much changed and commit the result. It stops if a source or its terms changed. Read them, update the notices and the hashes in `release.json`, then run it again.

The desktop’s [offline map](desktop/src/features/network/world.json) contains continent names and the tiles each country covers in a grid 100 columns wide, numbered from the top left row by row. They come from projected [Natural Earth 1:50m map units, v5.1.2](https://github.com/nvkelso/natural-earth-vector/blob/v5.1.2/geojson/ne_50m_admin_0_map_units.geojson) (public domain), grouped by two-letter country code. A tile belongs to the country covering most of it if at least 40% is land. A country left without a tile gets the nearest one that isn’t another country’s last.
