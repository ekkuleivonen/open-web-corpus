# Your first query

This guide runs one peer, crawls a small amount of public web text and queries what it keeps. It creates a network of your own; it does not join an existing network. Crawling and querying are local today. A network of peers sharing crawl work, stored data and queries is still being built.

## Install owc

On Linux or macOS, download and inspect the installer, then run it:

```sh
installer=$(mktemp)
curl -fsSL https://openwebcorpus.org/install.sh -o "$installer"
less "$installer"
sh "$installer"
rm "$installer"
export PATH="$HOME/.local/bin:$PATH"
owc --version
```

The installer downloads the latest release for your operating system and processor, checks its SHA-256 checksum and puts `owc` in `~/.local/bin`. It needs `curl` or `wget`, `tar`, and `sha256sum` or `shasum`. Set `OWC_VERSION=0.1.0` when running it to select that release. Linux and macOS releases support x86-64 and ARM64. Windows support is planned.

The [desktop installers](architecture/gui.md#installing-it) also carry `owc`. On macOS with v0.1.0, use `install.sh` above for the command line. The **Install owc Command…** menu item is only in builds from `main`. The Linux `.deb` installs the command on `PATH`. Check `owc --version` if you have installed both ways: your shell may find a different copy.

## Create a network and start its peer

Use a separate temporary data folder for this first run. Keep the same terminal open so the variable remains available:

```sh
owc_data=$(mktemp -d /tmp/owc-first-XXXXXX)
owc --data "$owc_data" network create first-query --no-start
owc --data "$owc_data" network use first-query
owc --data "$owc_data" peer start
owc --data "$owc_data" status
```

Creating a network makes you its first owner and creates member and peer keys. `--no-start` lets you start the peer separately here; without it, creation starts the peer automatically. The peer runs in the background and continues after the terminal closes.

Every command for this temporary peer needs `--data "$owc_data"`. Without it, v0.1.0 uses `$XDG_DATA_HOME/owc` if `XDG_DATA_HOME` is non-empty, otherwise `~/.local/share/owc`. Builds from `main` use `~/.local/share/owc` on both Linux and macOS. `network use` selects a network within that data folder; `-n first-query` can override the selection for one command. The desktop app uses the default folder and will not see this temporary peer.

## Capture a few pages

Choose a site you have permission to crawl. The current crawler does not check `robots.txt`, even when the network setting is enabled. Fetching uses your connection’s network address. Sites can rate-limit or challenge that address, affecting others who share the connection. Use a small limit. For a first request:

```sh
owc --data "$owc_data" crawl 'https://example.com/*' --limit 3
```

The command prints requests and a final summary. The limit is a ceiling, not a promise of three pages: a crawl follows matching links, so it can finish with fewer. Quote patterns so the shell does not expand `*`. To use your own site, replace the pattern with its public HTTP or HTTPS address. Localhost and private network addresses are refused.

OWC keeps text responses, not browser screenshots, and does not execute page JavaScript or get past bot challenges. A request can therefore succeed without producing the page you expected. Inspect captures rather than treating a small result as evidence that a site has little content.

## Query the captures

```sh
owc --data "$owc_data" sql "SELECT url, http_status, flags FROM captures LIMIT 10"
owc --data "$owc_data" sql "SELECT site, host, pages, captures FROM hosts"
owc --data "$owc_data" sql "SELECT url FROM pages LIMIT 10"
```

`captures` includes failed and flagged fetches. `pages` selects the latest unflagged capture of each address, excluding redirects. Zero rows describes this corpus, not the web.

Parsed rows are built in the background. If the following query returns no rows immediately after a crawl, wait briefly and run it again:

```sh
owc --data "$owc_data" sql "SELECT p.url, d.text FROM dom d JOIN pages p USING (capture_id) WHERE d.name = 'h1' LIMIT 10"
owc --data "$owc_data" sql "SHOW TABLES"
owc --data "$owc_data" sql "DESCRIBE captures"
```

The [schema](schema.md) explains the tables and columns. Queries are read-only. Their limits are half the memory the peer offers, two minutes and 80 MiB of answer; a query that exceeds a limit fails. The [command reference](architecture/cli.md) distinguishes working commands from the planned interface.

## Stop the peer

```sh
owc --data "$owc_data" peer stop
```

Stopping keeps its keys and captures. Start it again with the same data folder and network selection to query them later. The terminal’s variable will disappear when it closes, so save the folder path if you want to keep this trial. Once stopped, the temporary folder can be deleted if you no longer need its data or keys.

## Keep using OWC

For a new collection in the default folder, omit `--data`. The desktop app can see this peer if it uses the same default folder. On v0.1.0, check that the app and terminal have the same `XDG_DATA_HOME` setting. It does not copy the trial’s keys or captures.

```sh
owc network create my-web --no-start
owc network use my-web
owc peer start
```

If you already have a network, choose its name from `owc network list` and skip creation. OWC remembers your selection. Use `owc peer stop` when you’re finished and `owc peer start` to resume. See [`owc peer offer`](architecture/cli.md#peers-owc-peer) to adjust resources and [running a peer](running-a-peer.md) before sharing your connection with others.

## Verification scope

This flow was checked with the installed v0.1.0 Linux x86-64 release using temporary data and two controlled HTML pages in an isolated network with no outside route. Both pages appeared in `captures` and `pages`, the host had two pages and two captures, and the heading query returned both headings. The test substituted its controlled HTTP address for `https://example.com/*`; it did not contact that site or join a public network. macOS, ARM64, desktop installation and live HTTPS fetching were not checked in this walkthrough.
