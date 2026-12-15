# Your first query

This guide uses a build of `main` on Linux or macOS. You can create a network of one, collect a few pages and query them without another peer. If you invite someone or join a network, the default settings **share sealed archives automatically**. A peer can also [keep the first copy of a capture](running-a-peer.md#where-the-first-copy-goes) for you. Another peer can [index new captures](running-a-peer.md#where-to-query-a-capture). Ask from either peer. The selected peer coordinates the [network query](running-a-peer.md#ask-from-any-peer); there’s no need to copy the collection. [Check what you’ll share](running-a-peer.md#invite-another-computer) first.

## Build owc

From the repository root with [Rust installed](../CONTRIBUTING.md#choose-checks):

```sh
cargo build -p owc
export PATH="$PWD/target/debug:$PATH"
owc network --help
```

Check that the help lists `create`, `invite` and `join`. The [v0.1.0 release](https://github.com/ekkuleivonen/open-web-corpus/releases/tag/v0.1.0) has different commands and a different data layout. It cannot join this network. Keep older data with the version that wrote it. This build won’t convert it or choose one of your old collections for you.

## Create a network and start its peer

Use a separate temporary data folder for this first run. Keep the same terminal open so the variable remains available:

```sh
owc_data=$(mktemp -d /tmp/owc-first-XXXXXX)
owc --data "$owc_data" network create
owc --data "$owc_data" status
```

Look for three different IDs (network, fleet and peer), `status running`, `neighbours 0` and a [contribution](glossary.md) with five roles. No relay, country database or invitation is needed. A `null` value means unknown, not zero. The peer runs in the background after the terminal closes.

If you plan to keep this fleet, run `owc --data "$owc_data" fleet backup my-fleet.key`. Save the file somewhere safe on a different device. Anyone with the fleet secret can act as your fleet and OWC cannot recover it for you.

Every command for this temporary peer needs `--data "$owc_data"`. Otherwise OWC uses `~/.local/share/owc`. Each folder holds one peer in one network. Creating or joining again in the same folder fails. To give a new network a label, use `network create --name "My collection"` instead. A name is not an invitation.

## Capture a few pages

Choose a site you have permission to crawl. The crawler does not check `robots.txt`. Fetching uses your connection’s network address. Sites can rate-limit or challenge that address, affecting others who share the connection. Use a small limit. For a first request:

```sh
owc --data "$owc_data" crawl 'https://example.com/*' --limit 3
```

The command prints requests and a final summary. The summary counts confirmed captures, not backups. On your own, `owc --data "$owc_data" status` will show an open archive, then a shortfall when it seals. You can query it straight away. The limit is a ceiling, not a promise of three pages: a crawl follows matching links, so it can finish with fewer. Quote patterns so the shell does not expand `*`. To use your own site, replace the pattern with its public HTTP or HTTPS address. Localhost and private network addresses are refused.

OWC lets you query text, not browser screenshots. Builds from `main` also [archive complete responses](running-a-peer.md#read-a-saved-response-offline), including binary files. OWC does not execute page JavaScript or get past bot challenges. A request can therefore succeed without producing the page you expected. Inspect captures rather than treating a small result as evidence that a site has little content.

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

The [schema](schema.md) explains the tables and columns. Queries are read-only. Their limits are half the memory the peer may use, two minutes and 80 MiB of answer; a query that exceeds a limit fails. See [running a peer](running-a-peer.md#use-the-command-line) for common commands.

## Stop the peer

```sh
owc --data "$owc_data" peer stop
```

Stopping keeps the key and captures. Run `owc --data "$owc_data" peer start` to resume with the same IDs. The terminal’s variable will disappear when it closes, so save the folder path if you want to keep this trial. Once stopped, the temporary folder can be deleted if you no longer need its data or key.

## Keep using OWC

For a new collection in the default folder, run `owc network create`. If you already have a stopped peer there, use `owc peer start` instead. The desktop app can see this peer. It doesn’t copy the trial’s key or captures.

To invite **another person**, use `owc network invite`. Send the ticket privately. They run `owc network join <ticket>` in a fresh data folder and get a separate fleet. To add **your own computer**, use `owc fleet invite my-computer.invitation`. This file contains your fleet secret. Transfer it securely, run `owc fleet join my-computer.invitation` there and delete both copies of the invitation. Check `owc status` on both: the network ID should match, the peer IDs should differ and only your own peers should share a fleet ID. See [running a peer](running-a-peer.md#invite-another-computer) for privacy, limits and troubleshooting.
