# Open Web Corpus

Open Web Corpus is open-source software for collecting public web pages, keeping their history and asking questions with SQL.

**You can crawl and query on one computer.** You can also [add your own computer to your fleet](docs/running-a-peer.md#add-my-computer) or [invite another person](docs/running-a-peer.md#invite-another-person) to [keep copies of sites together](docs/running-a-peer.md#how-holders-keep-a-site). You can [ask from any peer](docs/running-a-peer.md#ask-from-any-peer) without downloading the collection. Copies don’t add captures to SQL. Only join people you trust with complete responses, including headers, and with the conditions they run for your queries.

## Try it

Install the desktop app on macOS or Linux:

```sh
curl -fsSL https://openwebcorpus.org/desktop-install.sh | sh
```

Or install the headless `owc` command:

```sh
curl -fsSL https://openwebcorpus.org/headless-install.sh | sh
```

Both installers make `owc` available in `~/.local/bin` and add that folder to your `PATH` in your shell’s startup file if needed. Run the same command again to upgrade, or pass `--uninstall` (`| sh -s -- --uninstall`) to remove it. If a peer is running during an upgrade, the installer stops it, upgrades it and starts it again.

Follow [Getting started](docs/getting-started.md) to install `owc`, create a peer and crawl a few pages. This query shows which hosts you’ve collected data from and when you last saw them:

```sql
SELECT site, host, pages, captures, last_observed_at
FROM hosts
ORDER BY pages DESC;
```

OWC keeps text such as HTML, JSON and CSV. It follows links and renders public pages that need JavaScript, but does not log in, pay for access or bypass bot blockers. Check the site’s rules before crawling: the current crawler does not check `robots.txt`.

Crawl the same pages again to build a history. Use the [schema](docs/schema.md) to compare versions or inspect the text, links and flags for each capture. Queries are read-only and subject to [memory, time and answer limits](docs/schema.md#query-limits).

## Why share the work?

Suppose you collect the terms of 5,000 companies to find out what they say about AI training. A year later, someone asks which companies made it harder to cancel a subscription. You may already have last year’s terms, even if the companies have replaced them.

Today you can compare versions you’ve saved yourself. [We want people to be able to work together](docs/overview.md). One other peer might have a version you missed. A few could each check a different set of companies. A hundred could search years of history that wouldn’t fit on your computer and send back just the changes.

However many peers help, you need to know which companies they couldn’t check. “We couldn’t find last year’s terms” isn’t the same as “nothing changed”.

## Find your way around

- [Getting started](docs/getting-started.md): install OWC, collect a few pages and ask a question.
- [Glossary](docs/glossary.md): what we mean by peer, contribution, fleet and network.
- [Running a peer](docs/running-a-peer.md): use the command line or desktop app, understand what sites see and protect your collection.
- [SQL reference](docs/schema.md): find a table, compare versions and check what’s missing.
- [Contributing](CONTRIBUTING.md): how we choose one thing to build, decide what to reuse and check the result.

[Suggest an investigation](https://github.com/ekkuleivonen/open-web-corpus/discussions/categories/ideas) or [ask a question](https://github.com/ekkuleivonen/open-web-corpus/discussions/categories/q-a). We’d like to know what collecting your own data has involved and what you couldn’t do.

OWC is released under the [MIT licence](LICENSE).
