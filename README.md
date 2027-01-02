# Open Web Corpus

[Open Web Corpus](https://openwebcorpus.org) is open-source software for collecting public web pages, keeping their history and asking questions across many pages at once—with SQL, the desktop browser or an AI agent.

The goal is one global network everyone can join. It is still early: right now you start in [solo mode](docs/glossary.md) on your own computer with your own pages, and can [add your own computers](docs/running-a-peer.md#add-my-computer), [invite people you trust](docs/running-a-peer.md#invite-another-person) into a shared network, or [request an invitation to the early test network](https://github.com/ekkuleivonen/open-web-corpus/discussions/606).

## What it does

- **Collect and keep history.** Capture one page or follow links across a site, including JavaScript-rendered pages. Collect the same pages again later to compare versions.
- **Browse offline.** Open saved pages, step through capture timelines, follow incoming and outgoing links, inspect parsed HTML/JSON/CSV rows, or highlight an item in **Browse** to turn everything like it into a reusable SQL view.
- **Query with SQL or an AI agent.** Run deterministic, read-only SQL over your captured pages (`owc sql` or the desktop **SQL** view), or let a local AI harness (Claude Code, Codex, Antigravity or Pi) write queries, draw charts and check coverage while keeping every answer traceable to saved pages.

```sql
SELECT site, host, pages, captures, last_observed_at
FROM hosts
ORDER BY pages DESC;
```

OWC keeps text such as HTML, JSON and CSV. It renders public pages that need JavaScript, but does not log in, pay for access or bypass bot challenges. Check the site’s rules before crawling: the current crawler does not check `robots.txt`.

## Try it

Install the desktop app on macOS or Linux (starts automatically in solo mode on first launch, and also installs the `owc` command):

```sh
curl -fsSL https://openwebcorpus.org/desktop-install.sh | sh
```

Or install the headless `owc` command for servers and terminal use:

```sh
curl -fsSL https://openwebcorpus.org/headless-install.sh | sh
```

Both installers put `owc` in `~/.local/bin` and add it to your `PATH` if needed. Run the same command again to upgrade, or pass `--uninstall` (`| sh -s -- --uninstall`) to remove it.

On **Windows 10/11 (x86-64)**, download and run `Open-Web-Corpus-Setup.exe` from [GitHub Releases](https://github.com/ekkuleivonen/open-web-corpus/releases/latest). It installs per user with no Administrator prompt, adds `owc.exe` to your user `PATH`, and starts in solo mode on first launch. For CLI-only use on Windows, download `owc-x86_64-pc-windows-msvc.zip` from the same release. Uninstall through Windows **Settings → Installed apps** (your saved data in `%LOCALAPPDATA%\owc` stays intact unless you run `owc peer delete` first).

Follow **[Getting started](docs/getting-started.md)** to collect your first pages and run your first queries in the desktop app or from the command line. Use the [SQL reference](docs/schema.md) to explore the tables, compare versions and check coverage. Queries are read-only and subject to [memory, time and answer limits](docs/schema.md#query-limits).

Want to try a multi-peer network? We’re running a small, disposable early test network—drop a quick note with your computer and OS in [Discussion #606](https://github.com/ekkuleivonen/open-web-corpus/discussions/606) and we’ll send you an invitation.

## Why share the work?

Suppose you collect the terms of 5,000 companies to find out what they say about AI training. A year later, someone asks which companies made it harder to cancel a subscription. You may already have last year’s terms, even if the companies have replaced them.

Today you can compare versions you’ve saved yourself or share a network with people you trust. [Our goal is a global network](docs/overview.md) where peers pool storage and compute: one other peer might hold a version you missed, a few can divide sites between them, and many can query years of history that wouldn’t fit on one computer and return only the answers.

However many peers help, you need to know which pages they couldn’t check. “We couldn’t find last year’s terms” isn’t the same as “nothing changed”.

When you share a network today, peers can [keep copies of sites together](docs/running-a-peer.md#how-holders-keep-a-site) and [ask from any peer](docs/running-a-peer.md#ask-from-any-peer) without downloading the whole collection. Only join people you trust with complete responses, including headers, and with the conditions they run for your queries.

## Find your way around

- [Getting started](docs/getting-started.md): install OWC, collect a few pages in solo mode and query them.
- [What people want to do](docs/overview.md): what works today and where the project is heading.
- [Running a peer](docs/running-a-peer.md): CLI, desktop app, AI harnesses (`owc mcp`), networking and keeping data safe.
- [SQL reference](docs/schema.md): tables, CSS selectors, saved views, version comparisons and coverage.
- [Glossary](docs/glossary.md): what we mean by peer, solo mode, contribution, fleet, network and ranking.
- [Principles](docs/principles.md): the design rules we hold to.
- [Contributing](CONTRIBUTING.md): local setup, repository map, checks and how we decide what to build.

[Suggest an investigation](https://github.com/ekkuleivonen/open-web-corpus/discussions/categories/ideas) or [ask a question](https://github.com/ekkuleivonen/open-web-corpus/discussions/categories/q-a). We’d like to know what collecting your own data has involved and what you couldn’t do.

OWC is released under the [MIT licence](LICENSE).
