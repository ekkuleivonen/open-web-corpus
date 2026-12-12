# Open Web Corpus

**A shared, queryable copy of the public web, run on its members' computers.**

Open Web Corpus (OWC) is open-source software for networks that hold the public web as data. Join one, and you can ask questions across millions of pages in SQL, without building a crawler first. People and AI agents go straight to the questions.

> **Status: design stage.** The network is not built yet. This repository holds the design, which is open for comment, the test tooling, and the first parts of the program, in Rust: a single peer that crawls a site and stores it.

## Why

The web was built to be read one page at a time. Asking a question across thousands of pages, or watching how they change, still starts with building a crawler, storing what it finds and wrangling it into shape. That work is the same every time, and many people with a good question never get past it.

OWC does that work once, together. Pages become tables, and a network of ordinary computers keeps them, so that what one member asked for is there for everyone.

## How it works

- **Ask for a site, or a part of one.** The network follows its links and captures the pages. Ask again later and history builds up.
- **Query all of it.** Any member can query everything the network holds, in plain SQL. The computers that hold the data do the work, so a count over a million pages comes back as one row. You can export rows too. Only very large exports are refused, because the network is there to do that computing for you.
- **Share the work.** Your computer takes a share of the crawling, storing and computing. Many small contributions add up to something no single member could run.
- **Choose what your computer works on.** Anyone can ask for any site. You set which sites your own computer fetches and keeps, and by default that is all of them.
- **Start your own.** OWC is a technology for many networks. Anyone can start one with its own rules, and anyone can leave.

## What it would look like

```
$ owc crawl '*.example.org/*'
Crawl requested: every page on every host of example.org.

$ owc sql "SELECT site, host, pages, last_observed_at FROM hosts ORDER BY pages DESC LIMIT 3"
site              host                    pages  last_observed_at
gov.uk            www.gov.uk            610,033  2026-12-06 03:40
ycombinator.com   news.ycombinator.com  150,000  2026-12-01 22:31
python.org        docs.python.org        48,210  2026-12-04 09:12
```

The [mock session](docs/mock-session.md) walks through joining, querying, requesting and running a network.

## Good to know

- **You join by asking.** A network's admins approve new members, and each member's computers offer some storage, bandwidth and computing.
- **Your computer does some of the fetching.** Pages are fetched from members' own connections, within rate limits that protect each site, so the sites your computer fetches see its address.
- **Other members' computers see yours.** They exchange data with it directly, so they see its address too. The crawls you ask for are public under an id of your own, and your computers show that id.
- **A network's data is shared.** Everything it captures is open to all its members.
- **Crawling rules.** Each network’s owners decide whether to honour `robots.txt`. The current software records that choice, but the crawler does not yet check `robots.txt`.
- **Text first.** HTML, CSV, JSON and the like. Pages that need a browser come later. OWC does not bypass bot blockers.
- **Admins remove content.** Only a network's admins can, and every removal is public under the admin's id.

The [overview](docs/overview.md) is frank about the hard parts, including what we have chosen not to solve yet.

## Install

Nothing is ready to use yet, but the first parts can be installed on macOS and Linux. `owc` alone, into `~/.local/bin`:

```
curl -fsSL https://openwebcorpus.org/install.sh | sh
```

Or the desktop app, from the [latest release](https://github.com/ekkuleivonen/open-web-corpus/releases/latest). It carries `owc` from the same build. The Linux `.deb` puts `owc` on `PATH` at `/usr/bin/owc`. On macOS, choose **Install owc Command…** in the app's menu. The AppImage does not put `owc` on `PATH`; see [installing the desktop app](docs/architecture/gui.md#installing-it).

## Documents

| Document | What it covers |
|---|---|
| [Overview](docs/overview.md) | What OWC is, why, how it works, and the hard parts |
| [Architecture](docs/architecture/README.md) | The design, one file per area of work, and the parts to build |
| [Schema](docs/schema.md) | The tables you can query, column by column |
| [Decisions](docs/decisions/README.md) | The choices that are settled, one file each |
| [Glossary](docs/glossary.md) | Every term in one place |
| [Mock session](docs/mock-session.md) | What a member and an admin would type and see |

## Roadmap

The plan is a series of stages, each ending in a test that has to pass before the next begins: one peer that crawls a site, then tables and SQL, then several peers in one lab, then the first outside members, invited a few at a time, then pages that need a browser. After that, work is chosen by measurement. The stages, their tests and the work in each are tracked as [milestones](https://github.com/ekkuleivonen/open-web-corpus/milestones) and issues.

## Contributing

The most useful thing right now is to poke holes in the design. Ideas and questions go to [discussions](https://github.com/ekkuleivonen/open-web-corpus/discussions), and work is tracked in issues. See [CONTRIBUTING.md](CONTRIBUTING.md).

## Licence

[MIT](LICENSE).
