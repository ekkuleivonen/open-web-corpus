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

## Read a saved response offline

In builds from `main`, look under `networks/<name>/parts` in the data folder. The `.warc.gz` files are the archive, not exports. Each can hold many visits. Sealing renames an `open-` file to `segment-` without rewriting it. Keep the whole folder, including `head`, which marks the last confirmed write in each part. The Parquet files hold parsed tables.

A complete fetch has linked WARC 1.1 metadata, request and response records, each compressed separately. The response body is what the HTTP client received **before** decoding `Content-Encoding`, even for binary files. This is not a packet recording. OWC represents the exchange as HTTP/1.1, reconstructs the host and status line and leaves out transfer framing already removed by the client. The signed visit includes the client’s headers, including repeated values, and a separate hash of the original body. OWC doesn’t infer the fetching country from the site’s address.

For example, on a stopped copy, use Python with `warcio` installed. Replace the file name and address with your own. `raw_stream` reads the body without undoing the site’s gzip compression:

```python
from pathlib import Path
from warcio.archiveiterator import ArchiveIterator

with open('segment-example.warc.gz', 'rb') as archive:
    for record in ArchiveIterator(archive):
        if record.rec_type == 'response' and record.rec_headers.get_header('WARC-Target-URI') == 'https://example.com/terms':
            print(record.http_headers)
            Path('terms.body').write_bytes(record.raw_stream.read())
            break
    else:
        raise SystemExit('No complete response for this address in this file')
```

The default limit is 24 MiB both before and after gzip decompression. A refused, interrupted or over-limit fetch has metadata but no complete response. Check `captures.flags` in the [SQL reference](schema.md#captures). A complete HTTP error response, such as a 404, can still have a body. Keeping binary files uses extra disk space.

With the peer stopped, `owc -n my-web peer verify` recovers an interrupted append, then checks the visits, signatures and bodies. An unconfirmed tail can be discarded on recovery. If verification reports damage, keep the affected folder and check your backup. Listing captures alone doesn’t read every response body.

## Copy an older collection

Stop the old peer and back up the data folder first. If the peer crashed, keep the original untouched. Start and stop the **old build** once on a separate working copy of the data folder so it can recover unfinished writes. Check the visits against your backup before converting that copy. Conversion ignores temporary archive files but will not guess where a damaged Arrow stream should end. If any confirmed visits are missing, recover from a known good backup instead.

If your archive contains `open-*.arrows` or `segment-*.parquet`, use a build from `main` to make a separate WARC collection. Allow room for both copies. Choose a new name that doesn’t already exist:

```sh
owc -n my-web peer convert my-web-warc
owc -n my-web-warc peer verify
owc -n my-web-warc peer start
owc -n my-web-warc sql 'SELECT count(*) FROM captures'
```

Compare your usual queries before switching with `owc network use my-web-warc`. Conversion checks the signed visits and documents, preserves capture ids and signatures, and uses matching parsed rows where available. It copies the private key too: protect both copies and don’t run them as separate peers. Conversion leaves the original in place. If the archive can’t be verified, the command stops rather than publishing a partial collection.

If conversion is interrupted, check for hidden `.convert-` folders under `networks`. These can contain private data. The key is copied only after verification and row building, just before the finished folder is renamed. Retrying conversion from the same peer removes a matching key left in an inactive staging folder. Check that no conversion is running before removing any leftover working folders.

The old archive didn’t keep original compressed or binary bodies. Text it did keep is a WARC `resource` marked `OWC-Content-Decoded: true`, not an HTTP `response`. Its signed headers may still say `gzip`.
