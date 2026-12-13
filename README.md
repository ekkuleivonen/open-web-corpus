# Open Web Corpus

Open Web Corpus is open-source software for collecting public web pages, keeping their history and asking questions with SQL.

**Today you can do this on your own computer.** We’re building a way for people to share the work and query what others have already collected. Peers don’t work together yet and there’s no network to join.

## Try it

Install the command on macOS or Linux into `~/.local/bin`:

```sh
curl -fsSL https://openwebcorpus.org/install.sh | sh
```

Or download the [desktop app](https://github.com/ekkuleivonen/open-web-corpus/releases/latest). In v0.1.0 the app can query local data and show peer status. Use the command line to crawl pages. [Builds from `main`](docs/architecture/gui.md) can also request crawls, show the diary and control a standalone peer locally or over SSH.

Follow [Getting started](docs/getting-started.md) to create a peer and crawl a few pages. This query shows which hosts you’ve collected data from and when you last saw them:

```sql
SELECT site, host, pages, captures, last_observed_at
FROM hosts
ORDER BY pages DESC;
```

OWC keeps text such as HTML, JSON and CSV. It follows links but does not run JavaScript, log in, pay for access or bypass bot blockers. Check the site’s rules before crawling: the current crawler does not check `robots.txt`.

Crawl the same pages again to build a history. Use the [schema](docs/schema.md) to compare versions or inspect the text, links and flags for each capture. Queries are read-only and subject to [memory, time and answer limits](docs/architecture/queries.md#limits-and-failures).

## Why share the work?

Suppose you collect the terms of 5,000 companies to find out what they say about AI training. A year later, someone wants to know how easy it was to cancel a subscription. You may already have the pages they need, including versions the companies have since replaced.

We want that person to be able to start with a query. Members’ computers would collect pages in parallel, keep copies of earlier versions and do calculations where the data lives. You could investigate a collection too large to keep on your laptop, without one organisation having to preserve it for everyone.

Our [first step](https://github.com/ekkuleivonen/open-web-corpus/issues/7) is smaller: ask your home computer to crawl, close your laptop, then bring back a copy you can check and query with the home computer switched off.

Sharing has costs. A peer would also fetch pages for other members using your connection. Sites would see your network address. Read about the [tradeoffs](docs/overview.md#the-tradeoffs-behind-the-design), the [design](docs/architecture/README.md) and [what we’re building next](https://github.com/ekkuleivonen/open-web-corpus/milestones).

## Find your way around

| If you want to… | Read… |
|---|---|
| Install OWC and try a query | [Getting started](docs/getting-started.md) |
| Understand the work and risks of a peer | [Running a peer](docs/running-a-peer.md) |
| Understand the ambition and tradeoffs | [Overview](docs/overview.md) |
| Find a table or column | [Schema](docs/schema.md) |
| Understand how the parts fit together | [Architecture](docs/architecture/README.md) |
| Look up a settled choice and its reasoning | [Decisions](docs/decisions/README.md) |
| Look up a term | [Glossary](docs/glossary.md) |
| Contribute or build from source | [Contributing](CONTRIBUTING.md) |

We would like to hear what you want to find out from the web, what collecting your own data has involved, and where this design falls short. [Suggest an investigation](https://github.com/ekkuleivonen/open-web-corpus/discussions/254) or bring questions to [discussions](https://github.com/ekkuleivonen/open-web-corpus/discussions). Work that can be built or fixed belongs in an issue.

OWC is released under the [MIT licence](LICENSE).
