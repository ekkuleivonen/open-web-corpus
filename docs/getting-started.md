# Your first query

Start a network on Linux or macOS, collect a few pages and query them. If someone has already invited you, see [how to join](running-a-peer.md#invite-another-person). **Members share captures automatically.** The [dispatcher](glossary.md) hands out addresses and fetchers send captures to the site’s archivers. Indexers build the tables. On your own, your peer does all four jobs. With more peers, OWC [ranks them separately](running-a-peer.md#read-the-board) using the storage, CPU and memory they offer. You can [ask from any peer](running-a-peer.md#ask-from-any-peer). [Check what you’ll share](running-a-peer.md#invite-another-computer) first.

## Install owc

On macOS or Linux, run:

```sh
curl -fsSL https://openwebcorpus.org/headless-install.sh | sh
```

This puts the latest release of `owc` in `~/.local/bin` and installs its [browser](running-a-peer.md#the-browser-and-a-complete-peer). It works on x86-64 and ARM64. Linux needs glibc 2.35 or newer, as in Ubuntu 22.04 or Debian 12. The installer doesn’t create a peer. If you installed `owc` this way before and its peer is running, the installer stops the peer, upgrades it and starts it again.

If the installer says it added the folder to your `PATH`, open a new terminal or run the command it prints. Then check that your terminal finds `owc`:

```sh
owc --version
```

The [desktop app](../README.md#try-it) installer also links `owc` into `~/.local/bin` and adds that folder to your `PATH`. If the desktop app is installed and you want the headless command only, uninstall the desktop app first (`curl -fsSL https://openwebcorpus.org/desktop-install.sh | sh -s -- --uninstall`). To build from source instead, [install Rust](../CONTRIBUTING.md#choose-checks), run `cargo build -p owc` and add `target/debug` to your `PATH`.

## Create a network and start its peer

Use a separate temporary data folder for this first run. It leaves any peer you already have alone. Keep the same terminal open so the variable remains available:

```sh
owc_data=$(mktemp -d /tmp/owc-first-XXXXXX)
owc --data "$owc_data" network create --name 'Nordic news'
owc --data "$owc_data" status
```

Review the recommended [contribution](glossary.md) to Nordic news. Choose **Edit contribution** in the menu to adjust CPU in cores or memory and storage in GiB, **Restore recommendations** to reset custom limits, or **Start peer** to confirm and start. Until you confirm, you can choose **Cancel** without creating a peer.

In `status`, look for three different IDs (network, fleet and peer — add `--full` for full 64-character IDs), `Status: running`, `Complete: yes`, `no neighbours yet` and your CPU, memory and storage contribution. `Complete: yes` means the peer’s [browser](running-a-peer.md#the-browser-and-a-complete-peer) has rendered a page. Check **Fetching** to see whether it has enough [memory to fetch](running-a-peer.md#the-browser-and-a-complete-peer) a page now. Each data folder has its own browser, so on the first start this peer downloads another copy, about 130 MB. This can take a minute. Until then `owc sql` and `owc crawl` wait or are refused. **no neighbours yet (looking for other peers)** means the peer is running but has no neighbours yet. No relay, country database or invitation is needed. An `unknown` reading (`null` in `--json`) means unknown, not zero. The peer runs in the background after the terminal closes. It needs a positive contribution of CPU, memory and storage. If it can’t read its [contribution settings](running-a-peer.md#limit-your-contribution) or a limit is zero, it won’t start, or stops if already running.

If you plan to keep this fleet, run `owc --data "$owc_data" fleet backup my-fleet.key`. Save the file somewhere safe on a different device. Anyone with the fleet secret can act as your fleet and OWC cannot recover it for you.

Every command for this temporary peer needs `--data "$owc_data"`. Otherwise OWC uses `~/.local/share/owc`, where any peer you already have normally lives. Each folder holds one peer in one network. Creating a network again in the same folder fails. A newer invitation to the same network only adds [contacts](glossary.md) to the peer. The network name is a label, not an invitation.

## Capture a few pages

Choose a site you have permission to crawl. The crawler does not check `robots.txt`. Fetching uses your connection’s network address. Sites can rate-limit or challenge that address, affecting others who share the connection. Use a small limit. For a first request:

```sh
owc --data "$owc_data" crawl 'https://example.com/*' --limit 3
```

The [pattern](glossary.md#crawling) `https://example.com/*` follows links on `example.com`. Keep the quotes so your shell leaves `*` alone. If the pattern is wrong, `owc crawl` explains why and suggests fixes before it contacts the peer.

If you’re using the desktop app instead, open [Crawls → New crawl](running-a-peer.md#start-a-crawl). Enter `https://example.com/` in **Start at**, choose the first **All of example.com**, the one that leaves out subdomains, set **Capture limit** to `3` and choose **Request crawl**. When the dispatcher saves the crawl, **Crawls** opens. Watch **Collected** and **Ready to query** rise as the peer works.

The command prints requests and a final summary. The summary counts confirmed captures, not backups. Check the coverage below each SQL answer to see how many archived captures are ready. The limit is a target. A crawl can run out of matching links sooner. During a network split two dispatchers can go over the limit. Use `owc --data "$owc_data" crawl list` to [check the saved crawl](running-a-peer.md#find-a-saved-crawl) and see how many of its captures are ready to query.

Use a public HTTP or HTTPS address. A peer can accept a crawl for localhost or a private network address, but the fetcher refuses to visit it and records a `refused` capture.

OWC lets you query text, not browser screenshots. OWC also [archives complete responses](running-a-peer.md#read-a-saved-response-offline), including binary files. It renders public JavaScript pages in its headless browser, and never logs in, pays for access or bypasses bot challenges. A request can therefore succeed without producing the page you expected. Inspect captures rather than treating a small result as evidence that a site has little content.

## Query the captures

```sh
owc --data "$owc_data" sql "SELECT url, http_status, flags FROM captures LIMIT 10"
owc --data "$owc_data" sql "SELECT site, host, pages, captures FROM hosts"
owc --data "$owc_data" sql "SELECT url FROM pages LIMIT 10"
```

`captures` includes failed and flagged fetches. `pages` selects the latest unflagged capture of each address, excluding redirects. Zero rows describes this corpus, not the web.

Parsed rows are built in the background. If the following query returns no rows immediately after a crawl, wait briefly and run it again:

```sh
owc --data "$owc_data" sql "SELECT p.url, d.text FROM dom d JOIN pages p USING (capture_id) WHERE d.name = 'title' LIMIT 10"
owc --data "$owc_data" sql "SHOW TABLES"
owc --data "$owc_data" sql "DESCRIBE captures"
```

These examples also work without naming a site. `SHOW TABLES` and `DESCRIBE` stay on the peer you ask. For the other examples, the ranking skips peers that report no tables unless nobody has reported tables yet. A peer with a [no-answer note](glossary.md) still counts even when the ranking leaves it out of this request. On a network of one, your own peer is the ranked holder. If the board names no holder, the question fails. Check [how many peers answered](running-a-peer.md#ask-from-any-peer) before interpreting the rows.

The [schema](schema.md) explains the tables and columns. Queries are read-only. Their limits are half the memory the peer may use, two minutes and 80 MiB of answer; a query that exceeds a limit fails. See [running a peer](running-a-peer.md#use-the-command-line) for common commands.

## Stop the peer

```sh
owc --data "$owc_data" peer stop
```

Stopping keeps the key and captures. Run `owc --data "$owc_data" peer start` to resume with the same IDs. The terminal’s variable will disappear when it closes, so save the folder path if you want to keep this trial. Once stopped, the temporary folder can be deleted if you no longer need its data or key.

## Keep using OWC

On first launch, the desktop app starts a local peer in [solo mode](glossary.md) in the default folder (`~/.local/share/owc`) so you can crawl, browse, query and save views without joining a network first. To work with others, choose **Join a network** in the status bar. [Your pages and saved views come along](running-a-peer.md#move-to-another-network). From the command line, run `owc network create --solo` for solo mode, `owc network create` to start a network (or promote a solo peer in place) and `owc peer start` to resume a stopped peer. Neither copies a separate `--data` trial folder’s key or captures.

A peer in the default folder automatically sets up a [boot service](running-a-peer.md#automatic-startup-after-a-reboot) so it starts by itself after a reboot and restarts after a crash, while `owc peer stop` keeps it stopped until you start it again. On Linux servers, OWC tries to enable systemd lingering so the peer starts before anyone logs in, and prints the `sudo loginctl enable-linger` command if administrator permission is needed. Separate `--data` folders never install a boot service.

If inviting someone or adding a computer starts a network, OWC suggests a name from your account on this computer. Choose the name before you confirm. People you invite will see it and you can’t rename the network later.

- To invite **another person**, open **Network** and choose **Invite someone → Copy invitation**, or use `owc network invite`. The command needs a network first. If you’re in solo mode, run `owc network create` to start one with your existing pages. Send the invitation to someone you trust. They’ll get their own fleet.
- To add **your own computer**, open the menu at the bottom right and choose **Add a computer…**, or use `owc fleet add user@computer`. OWC installs itself there over SSH. See [add my computer](running-a-peer.md#add-my-computer) for Macs and computers without SSH.

Check `owc status` on both computers: the network ID should match, the peer IDs should differ and only your own peers should share a fleet ID. See [running a peer](running-a-peer.md#invite-another-computer) for privacy, limits and troubleshooting.
