# Running a peer

A peer is one running copy of OWC. It uses your internet connection and keeps what it collects on your computer. [Try it with a temporary folder](getting-started.md) before starting a collection you want to keep.

## Before you crawl

Only collect public pages you have permission to crawl. **OWC does not check `robots.txt`.** It doesn’t log in, pay for access, run JavaScript or bypass bot challenges. A successful request may return a challenge or an empty page.

Sites see your connection’s address. Blocks and challenges can affect everyone sharing it. Complaints may reach your connection provider. Each peer makes at most one request a second to a site and slows down after errors. Several peers sharing a connection don’t coordinate. Don’t rely on OWC to slow down across all sites if your connection is blocked.

## Use the command line

These commands describe `main`. Use `owc --help` and `owc <command> --help` to check your installed version. See [getting started](getting-started.md) for differences in v0.1.0.

| I want to… | Command |
|---|---|
| Create a collection and start its peer | `owc network create my-web` (add `--no-start` to leave it stopped) |
| Choose a collection | `owc network list` then `owc network use my-web`. Override for one command with `-n my-web`. |
| Start a stopped peer | `owc peer start` in the background or `owc peer run` in the foreground |
| Check on it | `owc status` or `owc peer diary --json --limit 20` for recent events |
| Ask for a crawl | `owc crawl 'example.com/*' --limit 10`. Choose a starting page with `--from` or supply patterns with `--file`. |
| Ask a question | `owc sql 'SELECT count(*) FROM captures'` or `owc sql --file question.sql` |
| Stop without deleting data | `owc peer stop` |

A network name selects a local folder, not a group of computers. The default data folder on `main` is `~/.local/share/owc`. `--data <dir>` changes it for one command. Keep using the same folder to see the same data.

Quote patterns so your shell leaves `*` alone. Use `example.com/a` for one address, `example.com/docs/*` for a path or `*.example.com/*` to include subdomains. A crawl follows matching links. It may miss unlinked pages or finish below the limit. Closing the terminal doesn’t stop an accepted crawl.

## Use the desktop app

In v0.1.0 you can see status and query local data. Use the command line for crawls. In builds from `main`, choose **This computer** or **Remote computer via SSH**. Find the peer, check its id and save the connection. You can request crawls, export results as CSV, read the diary and stop or restart the selected peer. Switching, disconnecting and quitting leave the peer running. On macOS, closing the window leaves the app in the menu bar.

For remote access, first connect in Terminal and verify the computer’s identity. The app needs a trusted SSH alias or `user@computer`, non-interactive login and Unix socket forwarding. It looks for `~/.local/bin/owc` on the remote computer. Use a matching build. Before updating, check which peers share that installation.

Remote control doesn’t copy pages home. Queries run on the selected computer. A remote computer receives the questions you send it. If it stops answering, check what happened before repeating a command.

## Protect the evidence

Back up the data folder with the peer stopped. Losing a disk can lose your only copy. Fetching a page again observes a new moment, not the earlier one. Protect the folder: anyone who copies the private key can sign as your peer. A lost key cannot be recreated.

A signature identifies the signer. It doesn’t prove the fetch happened as recorded or that the page still says the same thing. Check [coverage, freshness and provenance](schema.md#coverage-freshness-and-provenance) before drawing conclusions.
