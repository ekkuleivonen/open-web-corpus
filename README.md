# Open Web Corpus

Open Web Corpus is an open-source project to share the work of collecting web data, so each question makes the next one easier to answer. The aim is a shared database of the public web, kept on its members’ computers and queried with SQL.

You can crawl sites and query the results on your own computer. Peers do not yet work together. There is no network to join yet.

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

OWC keeps text such as HTML, JSON and CSV. It follows links but does not run JavaScript, log in, pay for access or bypass bot blockers. Check the site’s rules before crawling: the current crawler does not check `robots.txt`, even when the network setting is enabled.

Crawl the same pages again to build a history. Use the [schema](docs/schema.md) to compare versions or inspect the text, links and flags for each capture. Queries are read-only and subject to [memory, time and answer limits](docs/architecture/queries.md#limits-and-failures).

## Where this is going

The first planned exchange is to ask another computer to crawl, keep a verified copy and read it after that computer goes offline. Later, members share the work of collecting and querying the corpus. The peers holding the data do the computing, so counting matches across a million pages can return one number rather than a million pages. Every member can query the whole collection, regardless of who requested it. Anyone can start a network with its own owners, admins and rules.

A peer will fetch pages for other members using your connection, and sites will see its network address. Read [Running a peer](docs/running-a-peer.md) before joining a network.

See the [network requirements](docs/network/requirements.md) for what the network must do, the [design](docs/architecture/README.md) for how peers will use Iroh and [milestones](https://github.com/ekkuleivonen/open-web-corpus/milestones) for progress.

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

We would like to hear what you want to find out from the web, what collecting your own data has involved, and where this design falls short. Bring ideas and questions to [discussions](https://github.com/ekkuleivonen/open-web-corpus/discussions). Work that can be built or fixed belongs in an issue.

OWC is released under the [MIT licence](LICENSE).
