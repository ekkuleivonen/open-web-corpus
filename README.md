# Open Web Corpus

Open Web Corpus is an open-source project to share the work of collecting web data, so each question makes the next one easier to answer. The aim is a shared database of the public web, kept on its members’ computers and queried with SQL.

You can already use OWC to crawl a site, keep its responses and query them on your own computer. The shared corpus is still being built. There is no public network to join and query yet.

## What you can use today

A running peer follows links within an address pattern, keeps text responses and their capture times, and turns them into tables. You can query pages, document text, HTML nodes and links, JSON and CSV with read-only SQL. Crawl the same pages again to build a history. The desktop app and the `owc` command both control the same peer.

Membership, network settings and peer connections are implemented too. Peers can authenticate each other and exchange membership state and announcements. They do not yet share the crawling, stored corpus or query execution: your crawls and queries use your local peer’s data. The catalogue that will coordinate shared crawling is tested in a simulated network, but is not connected to the running program.

Start with [getting started](docs/getting-started.md) for installation, a first crawl and a query. Read [running a peer](docs/running-a-peer.md) before leaving one running, particularly if you plan to offer your own connection and disk.

## Try it

Install the command on macOS or Linux into `~/.local/bin`:

```sh
curl -fsSL https://openwebcorpus.org/install.sh | sh
```

Or download the desktop app from the [latest release](https://github.com/ekkuleivonen/open-web-corpus/releases/latest). It carries `owc` from the same build. The Linux `.deb` installs the command at `/usr/bin/owc`. On macOS, choose **Install owc Command…** in the app’s menu. The AppImage does not put `owc` on `PATH`; see [desktop installation](docs/architecture/gui.md#installing-it).

Once you have followed the setup in getting started and captured some pages, this query shows what your local corpus holds:

```sql
SELECT site, host, pages, captures, last_observed_at
FROM hosts
ORDER BY pages DESC;
```

The [schema](docs/schema.md) explains the columns and how to join the tables. Queries have limits: half the memory your peer offers, two minutes and 80 MiB of answer. A query that reaches a limit stops and says which one; narrow it and try again.

The crawler reads what the server sends. It does not render JavaScript, log in, cross paywalls or bypass bot blockers. Network owners can record whether their network honours `robots.txt`, but the crawler does not yet enforce that setting. Check a site’s rules before crawling it.

## Where this is going

In the planned network, members ask for crawls and share what they collect. The peers holding the data do the computing, so counting matches across a million pages can return one number rather than a million pages. Every member can query the whole collection, regardless of who requested it. Anyone can start a network with its own owners, admins and rules.

Sharing also has consequences. Peers connect directly and see each other’s internet addresses. Sites see the address of the peer fetching them. Crawl requests are public within the network under a member id; queries are visible to the peers that answer them. Running a peer means helping with other members’ work. The [overview](docs/overview.md) explains these commitments and tradeoffs, and the [mock session](docs/mock-session.md) illustrates the planned experience with sample output.

Implementation work and stage exit tests live in the [milestones](https://github.com/ekkuleivonen/open-web-corpus/milestones) and issues. The sequence moves from local crawling and SQL to peers working together, outside members, and browser-rendered pages; later work is chosen by measurement.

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
