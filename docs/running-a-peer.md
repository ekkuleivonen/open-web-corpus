# Running a peer

A peer is one running copy of OWC. It uses your internet connection. In builds from `main`, you can ask about a capture from any computer in the network. Another computer can keep the original. [Try it with a temporary folder](getting-started.md) before starting a collection you want to keep.

## Before you crawl

Only collect public pages you have permission to crawl. **OWC does not check `robots.txt`.** It doesn’t log in, pay for access, run JavaScript or bypass bot challenges. A successful request may return a challenge or an empty page.

Sites see your connection’s address. Blocks and challenges can affect everyone sharing it. Complaints may reach your connection provider. Outside the ranking experiment each peer makes at most one request a second to a site and slows down after errors. Several peers sharing a connection don’t coordinate. In the [ranking experiment](#what-gets-copied) each dispatcher instead allows **100 requests per site per second** by default. While peers disagree about who dispatches a site, each of those dispatchers allows that pace by itself. Use it only on test sites. Don’t rely on OWC to slow down across all sites if your connection is blocked.

## Use the command line

These commands describe `main`. Use `owc --help` and `owc <command> --help` to check your installed version. See [getting started](getting-started.md) for differences in v0.1.0.

| I want to… | Command |
|---|---|
| Create a network and start its first peer | `owc network create --name 'Nordic news'` |
| Save my fleet secret | `owc fleet backup <file>` |
| Invite another person into the network | `owc network invite` on a running peer |
| Accept either invitation | `owc join` (hidden paste) or `owc join --stdin < desktop.invitation` in a fresh data folder |
| Add another computer to my fleet | `owc fleet add user@computer` over SSH, or `owc fleet invite desktop.invitation` and transfer the file privately |
| Remove a peer in my fleet | `owc fleet remove <peer-id>` on a running peer |
| Recover my fleet | `owc join --fleet-secret my-fleet.key` with a network invitation in a fresh data folder |
| Start a stopped peer | `owc peer start` in the background or `owc peer run` in the foreground |
| Check on it | `owc status`, or [`owc logs`](#read-the-logs) for recent events |
| Ask for a crawl | `owc crawl 'example.com/*' --limit 10`. Choose a starting page with `--from` or supply patterns with `--file`. |
| Ask a question | `owc sql 'SELECT count(*) FROM captures'` or `owc sql --file question.sql` |
| Stop without deleting data | `owc peer stop` |
| Check that the collection is healthy | `owc doctor` on the running peer, or `owc doctor --json` |

One data folder holds one peer in one network. The default is `~/.local/share/owc`. Use `owc --data /path/to/folder` before each command to run a separate peer. OWC won’t replace a peer or convert older collections. Keep old data with its original program and use a fresh folder for this build. A name is a display label, not a way to select a folder or join a network.

Quote patterns so your shell leaves `*` alone. Use `example.com/a` for one address, `example.com/docs/*` for a path or `*.example.com/*` to include subdomains. A crawl follows matching links. It may miss unlinked pages or finish below the limit. Closing the terminal doesn’t stop an accepted crawl. To cancel, press **Ctrl-C** while `owc crawl` is still connected. With `--file`, this cancels the unfinished crawls from that command, not other people’s work.

### Read the logs

`owc logs` asks the running peer for its recent events and prints one line each, oldest first (IDs shortened here):

```text
2026-12-14 12:58:41.605  crawl_started crawl=18f120311cc03095p3807787 pattern=https://example.com/ limit=1
2026-12-14 12:58:41.677  archive       crawl=18f120311cc03095p3807787 peer=7b79b6f7… capture_id=a4c5a080… outcome=confirmed
2026-12-14 12:58:41.673  fetch         crawl=18f120311cc03095p3807787 address=https://example.com/ site=example.com status=200 parse_ms=23.209 took_ms=52.635 waited_ms=0.071
2026-12-14 12:58:41.700  crawl_ended   crawl=18f120311cc03095p3807787 ending=finished captured=1 took_ms=95.266
```

Lines that involve another peer name it, so you can follow a capture across computers by reading each peer’s logs. `--limit` chooses how many events, from 1 to 250 (default 250). `--json` prints the same events newest first, as `{"version":1,"peerId":…,"entries":[{"id":…,"fields":{…}}]}`. Each entry’s `id` stays the same while the entry is kept. If the peer is stopped, start it first; the logs are read through its private control socket.

The peer keeps its logs in `peer/logs.jsonl` and `peer/logs.older.jsonl`, readable only by you. Each file holds at most 16 MiB; when the newest is full it replaces the older one. A long value is cut to 4 KiB. Peers upgraded from a build that kept a diary carry `diary.jsonl` and `diary.older.jsonl` over on first start.

## Share a crawl

In builds from `main`, run the same command on **one** computer, alone or after [inviting other computers](#invite-another-computer):

```sh
owc crawl 'example.com/*' --limit 100
```

The peer you ask starts the crawl, keeps the queue and fetches the first page. If that page leads to several matching addresses, willing members can fetch different pages at the same time. The starter checks neighbours’ contributions for `compute:crawl` and recent recommendations first. If it needs more help, it can ask known peers for short lists of others to try. Even a neighbour that doesn’t fetch can recommend someone. Only the starter sends invitations. It doesn’t ask the whole network or wait for help before carrying on locally.

The starter shares its [CPU and memory allowance](#limit-your-contribution) across its crawls. It takes account of how many addresses are ready within the limit, budgets 11 MiB per helper for reports and measures how long reports take to decode and add to the queue. When short of capacity it gives out less new work but still takes replies. It can use more helpers again as capacity returns. When one crawl has several helpers and another is waiting for one, the first can give up a helper after its current report. If CPU or memory is unknown the starter doesn’t invite helpers.

A helper takes one address at a time. It needs a non-zero CPU contribution, at least 1,152 MiB of memory for fetching and parsing, and somewhere to put the original. It checks for local space or archive space contributed by a neighbour before asking for work. This doesn’t reserve space. If a peer is busy or backing off from the site, the starter waits longer between invitations, up to two minutes.

**Outside the ranking experiment, each fetcher uses its own connection.** It checks public addresses, waits at least a second between requests to the same site and slows down after errors, including when it also has crawls of its own. This is **not** a shared rate limit. Check that the site permits the combined load. To keep other members from using your connection to fetch pages, [remove `compute:crawl` from your contribution](#limit-your-contribution) before joining.

The fetching peer signs the capture with the shared crawl ID. It sends the starter the outcome and compressed matching links, not the page for a second round of parsing. [Archiving](#where-the-first-copy-goes) and [indexing for SQL](#where-to-query-a-capture) can each transfer the full capture separately. The starter checks the links against the pattern, the queue and the limit. An address already assigned reserves a place. Only confirmed saves count towards the result. SQL can still be catching up.

If a helper disappears or sends a broken or oversized result, the starter waits until **120 seconds from assignment** before making that address available again. A late reply can’t count or add links twice. Both attempts can leave genuine signed captures, so SQL can show more captures than the crawl counted. Look for `crawl_interrupted` and `crawl_retry` in the starter’s logs.

A large page is different from a broken reply. Reports are limited to 1 MiB with at most 100,000 candidates, 64 KiB per candidate and 8 MiB of expanded links. If the links don’t fit, the fetcher still saves the capture and reports that it left some links out. The starter follows the links that fit, writes `crawl_links_capped` in its logs and reports **capped** even if it collected fewer pages than you asked for. These limits also apply when working alone.

If the starter stops, nobody takes over. Restart it and **repeat the same command on that peer**, including the same `--from` and limit. Keep its `peer/crawls` folder intact. It can resume from its saved queue without collecting the other peers’ pages or waiting for all of them to return. A reported [unconfirmed archive write](#where-the-first-copy-goes) needs a check with that receiver instead of a timed retry. Repeating a finished crawl starts a new one.

If the queue goes missing, **don’t create an empty one**. The starter’s own pages can’t tell you what the helpers saved. If you have a consistent backup, stop the peer and restore the whole data folder, including its SQLite journals. On startup, a missing or empty queue for a running crawl in the permanent index makes that crawl `failed`. Its confirmed progress stays visible and you can still start other crawls. Repeating the command starts a new crawl, not a repair.

## Check crawl progress

In builds from `main`, run `owc crawl 'example.com/*' --limit 1000` on one peer using a site you may collect. While it runs, try this on the same peer or another member of the network:

```sh
owc sql 'SELECT crawl, peer, pattern, capture_limit, status, archived, indexed,
                started_at, updated_at, finished_at
         FROM crawls ORDER BY started_at DESC LIMIT 10'
```

You can see a crawl before any page is ready for SQL. `peer` here is the starter. To find the fetcher for each capture, look up the same `crawl` in `captures`. The [columns](schema.md#crawls) count confirmed captures, not addresses waiting in the queue or copies of the same capture. Use `updated_at` to see when progress last changed. The times are UTC.

| Status | What it tells you |
|---|---|
| `crawling` | There’s still fetching, link discovery or assigned work. |
| `archiving` | Fetching has ended but an archive write still needs confirmation. |
| `indexing` | Collection has ended but some saved captures still need a confirmed result for SQL. |
| `completed` | Every accepted capture has a result. A crawl can finish below its limit or stop at a cap. |
| `failed` | The crawl couldn’t finish. Check the starter’s error and logs. |
| `cancelled` | The caller cancelled the crawl. Stopping a peer or closing a terminal isn’t cancellation. |

Fetching, archiving and indexing overlap. You might not see every status. `finished_at` stays empty until one of the last three. For example, **`indexing`, 1000 archived, 997 indexed** means that three confirmations are missing. Leave the starter and the [peers checking sealed originals](#fill-gaps-from-sealed-archives) running. Once the three results are ready, look for **`completed`, 1000, 1000**. Don’t start another crawl. A recorded parse error and a page with no headings both count. A different capture of the same address can’t fill a gap. If you upgrade the parser while a crawl is unfinished, the starter checks those captures against the new parser. `indexed` can drop while it catches up. A completed crawl keeps its historical result.

**Completion is not a backup or a promise that you can query those pages here.** A query just about `crawls` reads local summaries or asks for signed summaries over the network. It doesn’t need page rows or lists of captures. It combines copies of the same crawl and uses the latest confirmed progress it finds. If the starter stops, another holder can show the last known result and time. Nobody takes over the crawl. An incomplete lookup is a warning or an error, not proof that there were no crawls. To see the status alongside matching captures, [join the tables](#ask-from-any-peer).

Alone, you can finish with one record. With the default [copy target](#check-for-another-copy), one other willing `storage:index` peer keeps the summary and the exact list of confirmed capture IDs. With more peers, different crawls can go to different holders. The first missing copy doesn’t wait. If a confirmed holder stops answering, the others allow it 24 hours by default to return before replacing it. The starter checks for progress and refreshes copies in small batches. A copy of a running crawl can lag behind. The directory can also hold a signed summary without the list. Keep the starter’s queue private: it’s needed only for unfinished work and is removed when collection ends.

On cancellation or failure the starter keeps the reason and any outstanding archive checks privately. Look for `crawl_retired` in its logs for the reason and number of checks. An uncertain write doesn’t count as a confirmed save.

Back up `peer/index/crawls-v1.sqlite` and `peer/index/crawl-directory-v1.sqlite` with the rest of the stopped peer. Allow space for the pattern, starter, times, counts, receipts and SQLite indexes as well as the 32 bytes per confirmed ID. In a test with one 1,000-capture crawl, the copy’s database used 128 KiB for 32,000 bytes of IDs and the rest of the record. Writes also need temporary space for the transfer and SQLite journal. Earlier builds discarded the IDs when a crawl finished. OWC doesn’t invent records for those older finished crawls from page counts.

## Ask from any peer

**On a development network that follows pieces**, try `owc sql "SELECT count(*) FROM captures WHERE site = 'example.com'"` on any peer. It asks one available holder per site. Use `WHERE site IN ('example.com', 'example.org')` for several sites. One peer can answer for both. For named sites, a peer that has just restarted waits for a match with a fellow holder’s list of sealed files before answering, unless it is the only holder.

Read the line below the rows. **1 of 1 peers answered. Coverage: 97 of 100 archived captures. 3 awaiting indexing.** means the answering holder has 100 captures and the question used the 97 already in its tables. The time since a match refers to sealed files, not the newest capture. If a holder stops during the question, the asking peer tries again without it. **Missing sites** names sites left out of the result, including totals. If none can be answered, you get no rows, not a count of zero.

Try `owc sql "SELECT count(*) FROM captures"` for all sites. The peer checks who is available on its [board](#read-the-board-on-the-ranking-trial-branch), including itself. Everyone available gets the same list of peers and storage offers. Each counts only the sites it holds for which it ranks first on that list. **3 of 4 peers answered** means the fourth peer’s rows are unknown, not zero. Even **4 of 4** can miss a site if the peer that ranks first hasn’t received it yet. A peer alone counts all its own sites.

`SHOW TABLES` and `DESCRIBE captures` stay on the peer you ask. Crawl summaries are unavailable in this experiment.

In builds from `main`, Alice and Bob can index different captures of Wikipedia pages. Charlie needs only a running peer in the same network. From Charlie, run `owc sql --file headings.sql` with this question, or paste it into the desktop app:

```sql
SELECT c.url, d.text
FROM captures c JOIN dom d USING (capture_id)
WHERE c.site = 'wikipedia.org' AND d.name = 'h2';
```

Charlie checks the [published views](#find-parsed-parts-before-running-sql) for that site against the captures in the crawl records he can find. Each holder joins its captures to their headings and returns the two columns. Separate captures and repeated headings stay separate. A copy is an alternative, not another capture. Replace `c.url, d.text` with `count(*)` to send back just a count from each holder. Charlie adds them up. Neither question contacts Wikipedia, transfers a WARC or copies the parsed files.

Use the same build of `main` on all peers. Charlie’s peer can reuse its connections to Alice and Bob for lookups without reusing the SQL result. Cancelling one query doesn’t stop another query, a crawl or a file copy. If a required holder goes offline and no other copy can answer, the query fails rather than counting missing captures as zero.

When Charlie asks again, his peer can reuse the coverage check if the crawl records and parsed versions are unchanged. A change to a holder’s SQLite write-ahead log during the check or a log over 8 MiB can prevent reuse. The holders still run the SQL.

As new pages arrive, the crawl starter updates a capture fingerprint for confirmed captures. Each writer separately updates one for the inputs it has accepted and one for the rows it has made ready. A new page needn’t make Charlie download every capture ID again. His peer compares these counts and fingerprints for the versions it selected. For a small gap it can use difference sketches to find and check just the differing IDs. A page can even be ready before it appears in the selected crawl records. It counts separately until it’s confirmed there.

A match isn’t proof that someone has a copy. Charlie still needs an available holder for each part. A peer receiving a sealed parsed copy builds its own fingerprint from the signed inputs it checks. If the writer is busy or unavailable, another holder of the same complete version can answer the check. Large gaps, older data or a version split between several partial copies can require a [check in batches](schema.md#query-limits). If the check fails, don’t use a partial answer. Try a narrower question or wait for indexing to catch up.

To find captures that mentioned a phrase and see how far each crawl got, try this on a site you collected. Replace `books.test` and the search term with your own:

```sql
SELECT c.capture_id, c.url, c.crawl, r.status
FROM captures c
JOIN documents d USING (capture_id)
JOIN crawls r USING (crawl)
WHERE c.site = 'books.test'
  AND d.text LIKE '%silver lighthouse%';
```

Two captures of the same URL have different IDs. To count matching **captures**, not crawls, by status:

```sql
SELECT r.status, count(*)
FROM captures c
JOIN documents d USING (capture_id)
JOIN crawls r USING (crawl)
WHERE c.site = 'books.test'
  AND d.text LIKE '%silver lighthouse%'
GROUP BY r.status;
```

The holders can test this phrase without sending the document text. The requesting peer joins the matches to the same signed summaries it used to check coverage. A missing required summary is an error, not a missing result row. Holders may need to read the metadata for every assigned capture to check which crawl IDs are required. They can [reuse those IDs in memory](schema.md#query-limits) while the assignment stays the same.

You can also ask about different captures of the same URL, use subqueries or read `pages` and `hosts`. [Some questions transfer more data](schema.md#coverage-and-remote-work) even if they return fewer rows.

The peer you ask coordinates the query. On your own it reads local tables. In a shared network it can still do all the work locally if it confirms that it has the whole selected view. Otherwise it asks just the holders it needs. A disconnected member can’t assume its copy is complete, even after a restart. If a required holder is unavailable, a worker stops or the peer can’t check the evidence, the query fails. **Discard all rows after an error**, even if they look complete. See [query limits](schema.md#query-limits).

**Ready doesn’t mean sealed.** As soon as a holder publishes rows, you can ask about them while the next pages arrive. Each holder keeps the selected version available for the query. A new publication or a file sealing doesn’t add pages halfway through an answer. If a holder reports that it’s at capacity, wait for another query to finish or try a narrower question. That error tells you nothing about how many pages are indexed.

Look below the rows, even for `count(*)`, `LIMIT 1` or no matches. For example:

> Coverage: 97 of 100 archived captures. 3 awaiting indexing.

This counts **captures**, not headings. Zero rows means no matches among the 97, not that the other three had none. You can keep working and ask again after [indexing catches up](#fill-gaps-from-sealed-archives). Don’t repeat the crawl. The check covers the selected site or, without a site condition, potentially the whole collection. Filtering by crawl, time or heading doesn’t narrow the check.

A [sealed archive check](#fill-gaps-from-sealed-archives) looks for captures that still need indexing. If Bob keeps a second copy of the archive, he can ask the same question as Charlie while that check runs. The copy doesn’t add captures to the answer. If the crawl records show saved captures but the peer can’t verify any of them in the selected views, SQL reports an error, not zero matches.

The [crawl records](#check-crawl-progress) can lag behind publication. If the answer includes inputs not yet confirmed in those records, OWC shows their ready and pending counts separately. They can’t stand in for missing captures. **Published views only** means no archived captures were confirmed in the records found, not that the collection is empty.

## Read headings while a crawl runs

With a build from `main`, run `owc crawl 'example.com/*' --limit 100` for a site you may collect. On a network of one with the default settings, open another terminal and use `owc sql 'SELECT DISTINCT crawl, site FROM captures'` to find the crawl ID. With other peers, use the same command once the capture is [indexed and published](#where-to-query-a-capture). Substitute the site and ID in `headings.sql`:

```sql
SELECT c.capture_id, c.url, c.observed_at, d.text
FROM captures c JOIN dom d USING (capture_id)
WHERE c.site = 'example.com' AND c.crawl = '<crawl-id>' AND d.name = 'h2';
```

Run `owc sql --file headings.sql` as often as you like. You can query ready rows before any of the crawl’s archive files seal. A capture is filed under the site of its own address. If a crawl follows a redirect to another site and keeps the target, use the target’s site to find it. On a network of one, **indexing pending** means this peer has unfinished rows, a known crawl with captures missing from this snapshot or a sealed file still to check. The warning covers the whole peer, not just your query. **Local indexing status unknown** means OWC couldn’t check local progress. On a shared network, [check the coverage](#ask-from-any-peer) before interpreting the result. The same heading can appear twice on a page or in separate captures. Check `documents.parse_error` if a document has no headings. If SQL reports an error, discard the answer and check the [query limits](schema.md#query-limits).

In builds from `main`, a capture’s parsed rows become visible together. You don’t need to wait for another page or for a file to seal. The peer writes a compressed Arrow stream for each table that has rows in that part of the index. Each stream seals independently at 32 MiB or the network’s `--max-age-seconds` (15 minutes by default), whichever comes first. The age runs from that stream’s first write, even across restarts and splits. It isn’t tied to the WARC’s clock. The peer seals idle streams too. If the clock moves back before the first write, the peer seals that stream rather than extending its lifetime.

The peer converts large streams to Parquet. Small sealed streams stay in Arrow until there’s enough to combine for that table. On a slow crawl, the peer also combines the four smallest files when eight small sealed files accumulate for one table.

At 256 MiB of Arrow and Parquet across the five parsed tables, the peer aims to split that part into two of about 128 MiB each. It keeps nearby addresses together, splitting a long history by observation time and then capture ID only when necessary. A single capture stays intact even if it exceeds the target.

Leave room for the replacement files alongside the old ones until earlier queries finish. A split writes Arrow before converting large tables back to Parquet. Allow several times the size of the part in free space: in one Wikipedia replay the DOM table was about 3.5 times as large in Arrow as in Parquet. This ratio depends on the pages. While the peer splits a part, new captures wait for their tables. Running queries keep their original view through appends, conversion and splitting.

After an interrupted write, the peer discards only the unpublished tail and retries from the saved capture. If a failure holds up new captures, SQL reports an error rather than silently omitting them. This can affect even a count of `captures`. If the disk fills, free space and restart the peer to retry. Converting and splitting don’t fetch or parse pages again or change the original evidence. They can trigger a [parsed copy update](#query-a-parsed-copy).

Before upgrading, back up the data folder. This build can read existing Parquet files, but earlier builds can’t read the new parsed index once this peer writes to it.

The first start after upgrading can take longer. A writer reads older capture metadata to build missing fingerprints. The crawl starter checks older membership lists and adds fingerprints to its signed summaries, including for finished crawls. This doesn’t change the confirmed IDs, completion time or parser version of finished crawls. A peer can still need the exact check until the starter publishes the update. A sealed parsed copy made without fingerprints also needs that check until the writer publishes a replacement.

### Find parsed parts before running SQL

In builds from `main`, a Rust client can ask a running peer for a **plan**, including while the WARC is open. SQL does this lookup itself when sharing a network. To inspect coverage separately, use the Rust client. For the headings example, use the private control socket in the peer folder:

```rust
use owc_control::{Client, parsed::Selection};

let plan = Client::connect(peer_folder).await?
    .parsed(Selection::Site("example.com".into()), false).await?;
```

A network plan for a whole site also checks the expected capture IDs against the available versions in batches of up to 128. A missing capture or unanswered check makes the plan incomplete, even if the total number of captures looks right. SQL can answer with a known indexing gap, but not an unanswered check. Use `true` instead of `false` for just this computer, with no network requests. `Selection::Url("https://example.com/terms".into())` finds candidates for that exact address across its history. `Selection::Range(first, last)` takes two inclusive `Point`s. Each has a `url` and an optional `capture` (observation time in nanoseconds and the 32-byte capture ID). Omit the capture to include the whole history at that end. Ordering uses reversed host labels, path, query, full URL, time and ID. Use the exact `site` value from SQL, not a suffix or wildcard.

- `views` separates [parsed sources](glossary.md) even when their addresses overlap. Each view names its source and version. Its `parts` give identities, versions, first and last keys, capture counts and compressed bytes for the five tables. These are **candidates**, not counts of matches. A part can cover other addresses on the same site. Apply the URL, crawl and heading conditions to the rows.
- `committed` and `parsed` count captures across that source, not just the selected addresses. A difference means **pending**: new rows might belong to the selection.
- `holders` lists claims about the same version. `reachable` lists those that replied, even if SQL wasn’t available. `available` lists those that checked the files for all selected parts. `partial` maps other responding holders to the selected part IDs they can answer. `sealed`, when present, describes the latest signed sealed version found, its capture count and holders claiming some or all of it. It can lag behind the writer. Don’t add its results to the writer’s. Choose one copy, not one job per holder. `stale` means the holder can no longer supply the requested version. `unchecked` means the lookup stopped before it could check that holder. Neither means the holder is offline. A plan doesn’t reserve the files for a later query.
- Check `incomplete` before using the plan. A missing index branch (`missing_branch`), a directory that only partly answered, pending captures or a view with no confirmed holder can all leave gaps. The peer also marks this plan incomplete while it has [sealed archive checks](#fill-gaps-from-sealed-archives) outstanding, even for other sites. Shared SQL needn’t wait for those checks. `limited` means only part of the answer fitted. Try a narrower range or retry after the parser, index or holder catches up. Don’t read an incomplete empty list as “nothing here”.

A network result covers the published views found through the responding `indexes` plus the local view. Even a complete empty selection says nothing about unpublished captures, other networks or unreachable publishers the indexes don’t know about. A split replaces one view with another. The peer checks the signed version and the hashes of the branches it reads. A remote copy must match the originating peer’s signed description or a local view. A replica can renew the writer’s signed sealed description and the branches it holds after the writer goes offline. A missing branch, an unverifiable description or a part without a ready holder leaves coverage incomplete.

Peers with `compute:sql` enabled publish descriptions and answer availability checks. The lookup itself sends no rows. About once a second a peer takes up to 32 items from its queue of changes, retries and renewals. It retries failed publications separately and aims to renew descriptions after 20 minutes. After an hour the directory stops using those descriptions for plans and discards expired branches. It keeps the last signed bounds for repair and for checking SQL coverage. If an expired description records more captures than any current view of the same source, SQL reports a gap rather than returning an older copy. An expired description can never prove that rows are available. Removing the role stops confirmations but doesn’t erase information others have received.

The directory is divided into eight groups by site. A site or URL lookup follows the shared address book to one group; a range crossing hosts can need all eight. It then requests only branches that could match. Each directory entry and each branch goes to up to two `storage:index` peers. Each routing search tries at most 12 contacts. A plan makes at most 12 remote availability requests, each checking up to 128 views on one holder. Directory replies are capped at 512 KiB each. The reader budgets the smaller of its memory allowance and 40 MiB for descriptions and replies. The directory database is `peer/index/parsed-v1.sqlite`, separate from the local tables and archive indexes. Back it up with the rest of the peer folder. It also holds writer assignments, so don’t delete it to clear a cache.

### Recover a damaged parsed index

If the error names a missing or damaged parsed file, run `owc doctor` while the peer is running. If it names damaged captures, sealed files or SQLite files, keep the data folder as it is and check your backup. Don’t try to repair the archive by moving index files.

If the doctor reports no other problem and only the parsed index is damaged, stop the peer and back up the whole data folder. Then move **both** the affected version folder and its matching manifest outside the data folder while the peer is stopped. For example, for `peer/index/parsed/-example.com/-/v2/0/2-links.arrows`, move `peer/index/parsed/-example.com/-/v2` and `peer/parts/-example.com/-/parsed-v2`. Leave the offsets, checkpoints and original responses in place. Restart the peer. It rebuilds those tables from saved captures without fetching the pages again. As during a crawl, only rows already built are visible. Keep the backup until you have checked the results.

## Invite another computer

**Check permission to share before inviting or joining.** By default, peers can fetch public pages for other members and receive a complete signed capture to index it or keep the original. They also share sealed archives and parsed parts automatically. Files can include request and response headers (including cookies), URLs, bodies and failed attempts. Older archive files and parsed parts can include captures from several sites. Members can keep copies even after you stop sharing. A peer may also hold other members’ files on your disk.

Both `owc network create` and `owc join` show the network, what will happen to your fleet and this computer’s recommended [contribution](glossary.md) before you confirm. Press `e` to edit CPU in millicores and memory and storage in MiB. Enter a lower amount to set a limit or the displayed recommendation to clear it. Press Return to keep an amount or `c` to cancel the edit. Save changes to return to the review. Press `r` there to restore the recommendations, `y` to confirm or `n` to cancel setup. The limits apply from the first announcement. To [change roles](#limit-your-contribution) too, add `--no-start`, edit `peer/contribution.json` and then run `owc peer start`.

For unattended use, explicitly confirm with `--yes`. For example, `owc network create --name 'Nordic news' --yes --cpu-millicores 500` or `owc join --stdin --yes --memory-bytes 2147483648 --disk-bytes 10737418240 < desktop.invitation`. These skip review. Use only invitations you’ve checked. Don’t put invitation text or keys in commands, logs or shell history.

In builds from `main`, each peer belongs to one [fleet](glossary.md) in one network. For example, your laptop and VPS share your fleet. Alice has her own fleet in the same network. OWC checks the keys, not who owns the computers. Setting up another network on the laptop requires another data folder, peer and fleet.

**Save your fleet secret somewhere safe.** Run `owc fleet backup my-fleet.key` and move the file to private storage away from this computer. It won’t overwrite an existing file. Anyone with the secret can act as your fleet. OWC cannot recover it for you. A fleet secret alone is neither a network invitation nor a backup of your collection. Backups and fleet invitations need local access to the peer’s files. They do not send the fleet secret through the control socket.

### Add my computer

On your laptop with the peer running, choose **My fleet → Add another computer**. Either route uses a private invitation containing **your fleet secret**. Only add a computer you trust with that secret. Connecting to an existing peer doesn’t add it to your fleet.

- **Save private invitation…** or run `owc fleet invite my-vps.invitation`. Never publish this file. Transfer it privately to your VPS and run `owc join --stdin < my-vps.invitation` there in a fresh data folder. Check that the review says you’ll join the sender’s fleet. Confirm, then delete the invitation from both computers.
- **SSH…** or run `owc fleet add user@computer` in a terminal. Use a trusted SSH alias or login on Linux with glibc (x86-64 or ARM64). First verify the host in Terminal and set up non-interactive login. Check the account, installation and available space. If needed, confirm installation of the matching release in `~/.local/bin`. Builds from `main` need a matching build on the other computer; the v0.1.0 download is incompatible. Review the **other computer’s** recommended contribution and choose **Add and start peer**. OWC sends the private invitation through SSH to `owc join` on that computer, not through the fleet connection. Its new peer uses `~/.local/share/owc/peer`. Setup won’t replace an existing peer. If interrupted, check `owc status` there before doing anything else.

Check `owc status`: the network and fleet IDs should match, but the peer IDs must differ. Don’t copy the laptop’s peer key. Any of your peers can invite another; the laptop has no special powers.

### Invite another person

Run `owc network invite` and send the output to Alice. This reusable network invitation **never includes your fleet secret**. It contains the network secret, copy and timing settings, name if set, and the inviting peer’s ID and contact details, which can include IP addresses. Check who sent it. A signature detects damage but doesn’t make the invitation private or tell you whom to trust.

You can share a network invitation privately or publish it as-is on a static website. Anyone with a copy can join and invite others. Taking it down doesn’t revoke copies. Publishing it doesn’t make untrusted participation safe. **Never publish a fleet invitation or backup.**

With a matching build and a fresh data folder, Alice runs `owc join`, pastes the complete invitation at the hidden prompt and presses Return. For a file she can use `owc join --stdin < news.invitation` and still review in the terminal. Either way, she should see **Nordic news** and a new fleet before she confirms. She should save her own fleet secret. A network ID or a damaged invitation is rejected before a peer is created. Ask for another invitation and try again.

Verification and setup don’t need a connection to the inviter. **Looking for other peers** means setup succeeded but there’s no neighbour yet. Don’t join again. Bring the inviter online and check `owc status` on both computers. They should show the same network ID, distinct fleet and peer IDs and, once connected, each other’s contributions. Each new peer starts with one contact and uses normal discovery. If many people join at once that contact can get busy. Another member can send an invitation from their own peer.

### Reconnect after a restart

In builds from `main`, start the peer with its usual data folder. If `owc peer stop` says the store is still closing, wait before restarting it. Even the peer that created the network can reconnect without a new invitation. Check `owc status` for neighbours and fresh contributions. One reachable contact is enough to get back in touch. While isolated, Iroh Gossip retries at increasing intervals, eventually about once a minute.

Each peer privately keeps up to four recent neighbours’ IDs and direct or relay addresses for this network in `peer/iroh-contacts.json`. It favours neighbours that are still connected and refreshes their addresses as it renews its contribution. A joining peer also keeps its inviter’s contact details. When a peer learns of a removal, it drops that peer ID from its recent contacts and skips it even if it was the inviter. These are hints about where to connect, not contributions or permission to work. Addresses can go out of date.

Without internet discovery, at least one side needs a working route to the other. Each peer tries to reuse its original UDP ports. If a port is busy, it starts on an available port and logs a warning in `peer/run/peer.log`. Free the original port and restart that peer to try it again.

If no known route works, bring a former neighbour back online or restore connectivity. If neither side can reach the other, you need a fresh contact. A new invitation lets a new peer join from a fresh data folder. It doesn’t update the contacts of a stopped peer. Don’t replace an existing data folder or repeat `owc join` there.

### Recognise, remove or recover peers

`owc status` lists verified peer and fleet IDs, including known offline peers. In `owc status --json`, `peer.fleetId` identifies this peer’s fleet, `peer.fleetIds` maps known peer IDs to fleet IDs and `peer.removed` lists removed peer IDs while running. This isn’t a live count or a complete list of the network. Once a peer knows 1,024 bindings for peers that haven’t been removed, it stops adding other fleets’ bindings from neighbours alone. Direct connections, its own fleet and removals are still checked and recorded. On the ranking trial branch peers save each batch of new bindings and removals before acknowledging it. On `main`, bindings from other fleets can be lost if a peer stops abruptly before the next minute’s save. A peer checks the fleet signature for its network and the peer ID authenticated by Iroh. Peers also sign their own fleet bindings so others can check them offline. Neither an SSH connection nor a display name proves fleet membership.

If Alice helps fetch pages, the crawl remains your fleet’s. Ask `SELECT crawl, peer, fleet_id FROM crawls` for the starters, then `SELECT crawl, peer, fleet_id, count(*) FROM captures GROUP BY crawl, peer, fleet_id` for the number of captures by each fetcher and fleet. [SQL](schema.md) keeps that distinction even if a peer stops or is removed.

To remove the VPS, find its peer ID in status and run `owc fleet remove <peer-id>` on your laptop. You can remove an offline peer but not a member of another fleet. Peers store signed removals and pass them on to neighbours, including on reconnect. Each peer rejects the removed ID once it learns of the removal, including after restarting. Removals accumulate, even if two peers remove one another. This doesn’t delete files, rewrite evidence or revoke the fleet secret. **Anyone still holding that secret can create a new peer and act as the fleet.**

If both computers are unavailable, ask Alice for a fresh **network invitation**. Use `owc join --fleet-secret my-fleet.key` in a fresh data folder and paste the invitation at the hidden prompt. Or choose **Recover your fleet…** in the desktop join review and open the backup. The saved secret must belong to that network. Check for your original fleet ID and a new peer ID. Recovery neither removes other peers nor reverses removals. It doesn’t restore lost data.

### What others learn

Iroh authenticates the peer ID, tries direct connections and can use relays. Even a peer on its own may contact n0’s address discovery and relay services. To skip these services, set `OWC_DIRECT_ONLY=1` in the environment every time you start a peer, including when creating or joining a network. Peers must then be able to reach each other directly. This doesn’t restrict crawls.

Connecting can reveal network addresses to peers and services. The [contribution](glossary.md) contains roles, capacity estimates and an optional country hint, not IP addresses, machine totals, private usage, invitations, keys or pages. A neighbour can remember what it receives. A peer looking for space can ask one neighbour for a suitable peer ID. Archive messages are separate: they can carry a signed capture, capture IDs, the original archive day, file hash and signed holder details, which can include contact addresses. Those helping with indexing can also see the parser version, the writer chosen for a capture and which peer is checking a sealed file. Parsed descriptions can reveal sites, boundary URLs including query strings, times, capture IDs, sizes, progress and holder addresses. A directory lookup can reveal the site, URL or range you want, but doesn’t include your SQL. Network membership gives no access to the private control socket or logs and no permission to start a separate crawl. Other peers in **your fleet** can read [recent logs and settings](#manage-my-fleet), even without SSH.

In builds from `main`, each peer also signs a [contribution report](glossary.md). Members can pass on your peer ID, signed fleet binding, publication time, roles, contribution, IP country when known and [OWC usage](#see-what-peers-contribute). The report contains no raw addresses, private names, measurements of other applications, logs, queries or secrets. OWC stops counting it after six hours, but someone else can keep a copy. Signatures identify the keys that signed a report. A member can create several peer and fleet IDs or report inaccurate figures. The counts aren’t verified numbers of computers or people.

A request for recommendations names a role, not a site or URL. The reply can share peer IDs, contact addresses, contributions and how long they remain valid. Recommendations stay in memory, can help another crawl and don’t extend the original contribution’s 180-second lifetime. A recommendation isn’t permission to fetch. Once connected, a helper says whether it’s ready for each new address. It can keep helping after the recommendation expires without becoming a direct neighbour. Both sides check network membership, and the invited peer can decline.

Other members can see crawl patterns, limits, times, progress and the starter’s ID. Holders and members checking coverage can also read the confirmed capture IDs. The queue, separate `--from` address and reasons for failure aren’t part of the replicated record.

A crawl invitation names the site. A helper learns the crawl ID, pattern, assigned address, requested spelling and any preceding redirect or refresh ID. It doesn’t receive the queue. The starter learns the helper’s results, including matching links and the archive peer. For a lost archive receipt, the helper can also share the receiver’s contact details and authorise the starter to check just that capture.

**Questions can reveal what you’re investigating.** The peer you ask sees the full SQL and answer. A holder doing work sees the assigned parts, columns, aliases, operations and conditions it executes, including literal URLs, crawl IDs or search terms. It can infer the question and see matching rows. When you combine `crawls` with pages, the requester also receives the distinct crawl IDs in the assigned inputs, even for captures your conditions exclude. A member can request rows from the parsed views you share. Only share with people you trust with the data and to return correct results. Signed descriptions don’t prove that someone ran a calculation honestly.

A holder checks network membership, its `compute:sql` role, capacity and the assigned version. It accepts limited read-only operations over those tables, not SQL text, file paths or instructions to contact a third peer. The peers use authenticated Iroh connections, not a public SQL server.

To investigate an expensive query, look under `peer.sql` in `owc status --json` on this computer. Compare the totals before and after asking. They group calls by role, pattern, optimiser version, outcome and `limiting_resource`, such as `transfer` or `memory`. In version 2, `operations` counts the work assigned, including for cancelled queries. For example, `holder_like` means a holder was asked to test a pattern. `coordinator_join` means the requesting peer had a join to finish. A cancelled operation may not have produced any rows.

The totals include jobs, elapsed time, peak engine memory reservations, bytes spilled to temporary storage and SQL bytes sent and received, excluding directory lookups and transport overhead. A holder counts rows towards the requester; the requester counts answer rows. These bounded totals stay in memory until restart. They don’t include SQL, literals, plans, results, error messages or peer identities. They’re available through the private control socket, not shared automatically. If reporting a problem, share just the relevant totals, not the whole status report.

In builds from `main`, both peers check network membership and signed fleet bindings over an OWC request connection before allowing a new Gossip connection. [Approval](glossary.md) lasts at most five seconds and works only for that connection. The request connection can close while idle without interrupting Gossip. Use matching builds on all peers: older builds that check membership on the Gossip connection cannot join these peers.

Neighbours compare peer and fleet IDs and removal status when they connect or reconnect. They exchange missing signed fleet updates in batches of up to 32, at most four batches a second. They pass on changes, giving removals priority. If a batch is interrupted, the sender checks what’s still missing and retries without waiting for another change. Repeated failures increase the wait to at most a minute. A new change cuts that wait short. Once caught up, peers send no periodic fleet updates. Removals accumulate, so the disk space and traffic needed to catch up grow with the removal list. Invite only people you trust: a member can create and remove many peer IDs.

The neighbours in `owc status` are this peer’s direct Gossip neighbours, not everyone in the network. Peers announce their own contributions only to these neighbours, on connection, when settings or country change and about once a minute (55–65 seconds). When comparing boards, a peer also sends a short digest of the contribution it has for that neighbour. The neighbour sends back its own contribution if it’s missing, different or at least two minutes old. This repairs lost updates without passing contributions on to other peers. A disconnected neighbour disappears. A connected neighbour with no valid update for 180 seconds shows **no current contribution** (`null` in `owc status --json`) until the next one arrives. The local peer keeps its own contribution up to date while running. It doesn’t save other peers’ contributions to disk.

### Limit your contribution

Both creation and joining enable all five roles: fetching (`compute:crawl`), answering queries (`compute:sql`), parsing (`compute:parse`), keeping originals and sharing archive copies (`storage:archive`) and serving parsed descriptions and daily archive receipts (`storage:index`). `storage:index` also lets the peer keep and serve other members’ crawl records and accept, parse and store new captures, including captures made by other members. `compute:parse` doesn’t control this or send separate parsing jobs. Remove `compute:crawl` to stop taking new addresses from other members. This doesn’t stop your own `owc crawl` command or prevent it from using willing helpers. Remove `compute:sql` to stop accepting remote SQL work, publishing parsed descriptions and confirming readiness. You can still ask questions. Remove `storage:archive` to stop accepting new originals, sharing sealed WARCs and checking them for missing captures. Sharing or receiving a sealed parsed copy needs both `storage:index` and `compute:sql`. Remove `storage:index` to stop serving the index and accepting new captures for SQL. **Your own crawls can send captures elsewhere for either purpose.** Changing roles doesn’t delete files or withdraw existing signed confirmations. Contributions don’t reserve capacity.

OWC recommends a contribution based on this computer’s hardware and updates it as resources change. Check `peer.contribution` in `owc status --json` for the current roles, CPU (1,000 millicores per core), memory and storage. Memory accounts for reported cgroup limits and the process address space limit where available. Under a cgroup limit, file cache can reduce the estimate even when the system could reclaim it. A missing reading is `null`, not zero. Inbound speed is unknown. Outbound speed starts unknown and uses actual file uploads lasting at least one second. The first sets the estimate; each later sample contributes a quarter. This measures recent transfers, not unused bandwidth.

For shared SQL coverage, allow 12 KiB per parsed source for its fingerprints and difference sketches. A writer reserves this much before accepting a live capture, when it doesn’t yet know whether the capture starts a new part. It releases the unused space after the write. A peer keeping a sealed parsed copy allows 6 KiB per part it verifies for coverage.

To answer SQL queries and contribute up to 64 MiB for indexes without accepting originals or sharing WARCs, save this as `peer/contribution.json` inside the data folder:

```json
{
  "roles": ["compute:sql", "storage:index"],
  "cpu_millicores": 500,
  "memory_bytes": 1073741824,
  "disk_bytes": 67108864
}
```

Limits can only reduce the recommended contribution. **The archive and index limits apply to your own crawls too**, even on a network of one. Each writer checks its current limits, not just the last contribution it announced. Open and sealed WARCs, replicas, both archive indexes, received crawl records, the crawl and parsed directories, sealed check progress, saved SQL inputs and sealed parsed collections count against `disk_bytes`. Leave extra room for the resulting tables, bookkeeping and temporary files. A zero disk limit rules out both local writes; a zero CPU limit rules out fetching for others, indexing new captures, accepting parsed copies and running SQL for others. Omit a field to use its default, or set `roles` to `[]` for no roles. The peer checks the file every two seconds. If the settings are invalid at startup or later, the peer logs a warning, disables all roles and reports unknown capacities until you correct them. You can still ask questions, but checks of shared coverage can fail. New captures need a willing receiver. With no settings file, OWC uses the defaults.

### Optional IP country

Builds from `main` include [DB-IP Country Lite](https://db-ip.com/db/download/ip-to-country-lite) in the peer, both on its own and with the desktop app. There’s nothing to install separately. The release build refreshes the database; running peers don’t download updates. [IP Geolocation by DB-IP](https://db-ip.com/), [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/).

OWC checks Iroh’s public direct addresses when they change, not the relay’s address. It sends no lookup request to a geolocation service. Without a usable database or agreeing results, `ip_country` is `null`. A code such as `FI` is a hint, not a person’s location or proof of where a particular page was fetched. When the hint is available, the fetching peer signs it with the capture and names `dbip-country-lite` as its source.

## Use the desktop app

In v0.1.0 you can see status and query local data. Use the command line for crawls. These instructions are for builds of `main`. If the default folder contains older collections, stop those peers with their original program, back up the whole folder and move it aside before setup.

1. At **Welcome**, choose **Join a network** and paste, drop or open an invitation. Or choose **Start a new network**, give it a name such as **Nordic news** and choose **Review network**.
2. Check the network name and whether you’ll have your own fleet or join the sender’s. Choose **Edit contribution** to change limits. **Restore recommendations** resets the draft; **Cancel** leaves the review unchanged. Choose **Save changes**, then **Join network** or **Start network**. This starts the peer in the background.
3. At **Finish**, choose **Save fleet secret…** for a new fleet. Keep the backup safe away from this computer. You can also do this later from **My fleet**. **Invite someone** copies a network invitation after you choose **Copy invitation**. **Add another computer** lets you save a private fleet invitation or [add a Linux computer over SSH](#add-my-computer). Both are optional. Choose **Open Network**. Reopening the app checks the saved peer; you don’t need to set it up again.

**Connect to an existing peer** is separate. Choose a saved connection or find the peer on **This computer** or **Remote computer via SSH**. Check its ID and save the connection. This doesn’t create a peer or change its network or fleet. If setup was interrupted, check here first. Start a stopped peer rather than joining again. Forgetting a connection doesn’t remove the peer. Switching, disconnecting and quitting leave the peer running. On macOS, closing the window leaves the app in the menu bar.

For a remote **connection**, first connect in Terminal and verify the computer’s identity. The app needs a trusted SSH alias or `user@computer`, non-interactive login and Unix socket forwarding. It looks for `~/.local/bin/owc` there. Install a matching build first: the v0.1.0 download doesn’t support this protocol. Check any custom data folders before updating. Make backups and private invitations on the computer holding the secret, not through remote control.

**Start a new network on a remote computer** is for a separate new network on Linux, **not** for adding a computer to your fleet. After checking the installation, the app shows the recommendation measured on that computer. Review the limits before creating a stopped peer. Check its ID, save the connection and choose **Start peer**. If the destination changes or SSH fails, check it in Terminal and use **Find peer** before retrying.

Remote control doesn’t copy pages home. The connected peer coordinates queries. A remote computer receives the questions you send it. If it stops answering, check what happened before repeating a command.

### Read the board on the ranking trial branch

On a running peer, `owc board` shows the latest signed peer reports it holds. Use `owc board --json` for the same figures in bytes and posting times in seconds since the Unix epoch. Normally storage offered is **additional** storage, not the total disk limit. In the ranking experiment it is half the filesystem size, capped by the saved storage limit. Filling the archive does not change that weight. A write still has to fit the current free space and contribution limits. Each site goes to the first three peers in its ranking, or as many as have a positive offer on the board. A peer reporting a different software version still counts in the ranking but is not asked to fetch, keep or answer. Unknown readings are `null`. In this build every member can see the software version too. Use the same build on every peer: earlier builds cannot read the new reports.

**Last matched a neighbour** (`lastMatchedNeighbourAtSeconds`) is the last time this peer found the same board at a neighbour, or **never** (`null`) since startup. **Caught up with one neighbour** (`caughtUpWithNeighbour`) means the local board still matches that reading, the neighbour is still connected and the board is below its limit. It doesn’t mean everyone agrees. The command reads the local board without contacting anyone.

A peer broadcasts its signed report on starting, on a change to its contribution settings or IP country, and on renewal. Saving settings through fleet management wakes the peer immediately. Edits to the file can take two seconds to notice. If there’s no neighbour yet, the latest local report waits for the first link.

Neighbours compare short digests on connection and every two seconds. They also compare on waking or learning a fleet update. A peer checks again after a burst of changes if it hasn’t matched a current neighbour. Only if the digests differ does it ask for missing reports or higher signed counters. It fetches up to four batches of 32 per comparison and continues straight away if it made progress and there’s more to fetch. It must already know the author’s signed fleet binding and not have a removal for that peer ID. If a report arrives first, learning the binding triggers a fresh comparison. A lost broadcast can wait until the next two-second check. Gossip can pass on a report even when the receiver won’t keep it.

The peer saves its counter before posting. Keep `peer/peer-report-counter.json` with your peer key when restoring a backup. The counter rises even if the clock moves back. If the file is missing, the peer starts from the current time in microseconds. If that is too low, a neighbour can return the peer’s own signed report so it can post above that counter. The board itself is in memory. After restarting, the peer gets other reports from its neighbours.

Posting time determines age, not which report wins. Future reports don’t count. Reports stay up for three days by default. Choose a different time at creation, for example `owc network create --report-stay-up-seconds 43200` for twelve hours. Invitations carry this setting. Each peer renews every quarter of that time or every six hours, whichever is sooner, staggered by peer ID. The shortest interval is one second. Short stay-up times are for testing: reports can expire before they spread.

Each peer keeps up to 1,024 reports of at most 2 KiB each. At the limit a newer report for an existing author can still replace the old one. A direct neighbour can displace the oldest report from another peer, but not this peer’s own report or another direct neighbour’s. Other new authors wait for space. Boards can then stay different and keep requesting repairs. Crawls and other work still use the separate 180-second contributions.

### See what peers contribute

In builds from `main`, **Network** opens after setup. It shows what the connected peer has heard in this network, **not who is online**. For example, to check Finland before a crawl:

1. Choose **Fetching enabled**. Select Finland on the map or use **Show figures for** with the keyboard. You’ll see how many peers reported, how many distinct fleets they belong to and how many enabled fetching. This doesn’t say they’re ready or that a crawl will fetch from Finland.
2. Switch between **By IP country** and **By continent**, or choose **Unknown** for peers without an [IP country](#optional-ip-country). No reports doesn’t mean there are no peers there. The offline map uses simplified [Natural Earth](https://www.naturalearthdata.com/about/terms-of-use/) boundaries. Some places are too small to show; use the list instead.
3. Compare totals and the median per reporting peer for each resource. Choose a resource under **Contribution by peer size** to see the number of peers and their share of the total in each range. Look for **Connected peer** in the range that includes your peer. Missing readings don’t count towards that resource. A reported zero counts towards the median, but there’s no percentage of a zero total.
4. Choose **Whole network** to clear the filter. **Refresh** rereads the connected peer. None of these actions asks other peers for reports or changes the peer that runs SQL and starts crawls. Manage your computers in **My fleet**.

**OWC usage** measures CPU and memory for the peer process only. It excludes separate parser processes, the desktop app and other applications. About once a minute it measures CPU time since the last reading, resident memory and its contribution. It keeps running totals, not individual readings. For each resource the app sums the peers’ averages over the periods they measured with a matching contribution. CPU utilisation is total CPU time divided by total contributed core-time over those observations. Longer periods count for more in that percentage. The current contribution can differ from the period average. A first report can have no usage readings; sleep or a restart can leave a shorter period. Bytes stored count towards the [storage limit](#limit-your-contribution). Additional storage is how much more the peer contributes, not what it has already stored.

**Catching up on `main`:** A peer reports at startup and every three hours on its own schedule, even with the desktop closed. It also replaces its report when its IP country changes or you edit its contribution settings. This can shorten the measurement period. Other peers see the change when they next receive the report. About every five minutes it asks one current neighbour for missing or newer reports. It does the same on joining, waking or reconnecting. A neighbour can pass on a report even after its author stops. The receiving peer must already know the author’s matching signed fleet binding. If a report arrives first, it can be fetched again after the fleet update. OWC keeps only the latest verified report per peer ID in memory, for six hours from publication. It excludes known removals. Restarting forgets these reports, not your collection.

There’s no complete list. Different peers can see different totals. Disconnected peers keep their own figures and any reports still fresh. Interrupted exchanges, clock differences and limits can leave gaps. Each peer keeps up to 1,024 reports and asks with at most that many IDs and times. A reply carries up to 32 reports of at most 2 KiB each. An exchange with one neighbour takes at most four requests, including a possible retry when joining or reconnecting. At the limit, the local report and those from direct neighbours take priority. Later exchanges can fill gaps as space becomes available. Crawls and other work still use the separate 180-second contributions, never this view.

### Manage my fleet

In builds from `main`, connect to your laptop in **Nordic news** and open **My fleet**. The list shows known members of the same network and fleet, excluding removed IDs. A saved SSH connection isn’t membership. **Connected peer** runs your SQL and starts new crawls. **This computer** runs the desktop. They can be different. Select a row to inspect it without changing the connection. Use **Logs** for the connected peer and the command line for [removals](#invite-another-computer).

- Select your VPS and choose **Edit name and icon**. Set **Helsinki** and **Cloud VM**. The VPS saves these labels. Your other fleet peers can read them; Alice’s separate fleet cannot. Before you know a name you’ll see a short peer ID. Use **Copy peer ID** to get the full ID. **Crawls** uses names already seen in this session without looking up every peer. Changing a name doesn’t change who started a crawl or fetched a page.
- Check the version, active crawl patterns and recent logs. A request returns up to 20 patterns and up to 20 log entries, newest first. Anyone in your fleet can read these details and edit names, icons and contribution limits. This doesn’t grant a shell, file access or access to the control socket. Keep your fleet secret private.
- **Capacity** is the computer’s total logical cores, memory and space on the data filesystem. **Available** estimates idle CPU, available memory and free storage there, allowing for limits on the process. On Linux, available memory includes inactive file cache the peer’s own cgroup can reclaim. **Contribution** is what the peer makes available now, not current usage or a reservation. A missing reading is **Unknown**. Saved limits can be higher than today’s contribution.
- Choose **Edit contribution**, lower memory and **Save changes**. The peer applies the settings without restarting. You can lower a saved limit even when the new limit is above today’s recommendation. The storage limit includes data already stored: if the peer holds 50 GiB and you set 60 GiB, it can contribute up to 10 GiB more. Lowering a limit never deletes data. Check the confirmed amounts. Unchanged limits and [roles](#limit-your-contribution) stay as they were. **Restore recommendations** clears the limits in the draft. **Cancel** discards the draft.

Only the selected peer is asked for private details. For another computer the connected peer uses Iroh, even if the two aren’t direct neighbours. The desktop refreshes the selection about every 15 seconds. Unused details stay in memory for up to 30 minutes in this session. A missed answer triggers two more attempts. **Couldn’t reach Helsinki** doesn’t mean it stopped. **Last seen** dates the last successful reading, not the last attempt. If the peer answers again, the details refresh automatically.

Choose **Restart via SSH** only if needed. Enter a trusted alias or `user@computer` and the absolute data folder if it’s not the default. SSH settings stay on this desktop, separate from the name and icon. Check the account, folder and peer ID before confirming. Restarting interrupts active work on the peer, not the computer. If SSH confirms it’s stopped, choose **Start peer** instead. A rejected identity doesn’t offer recovery. If SSH reaches the computer but can’t verify the running peer, check `owc status` there. OWC won’t force a restart. If SSH succeeds but Iroh can’t reconnect, check the peer and its connectivity on the other computer.

**Stop peer**, **Restart peer** and **Update OWC** on a remote Linux computer also use SSH. If the other peer doesn’t support this version of **My fleet**, you can still choose **Update OWC**. Check the installed and proposed versions and the peer ID before confirming. Automatic updates support the default installation and data folder. A running peer stops and starts again; a stopped peer stays stopped. If a reply is lost, check `owc status` and the installed version before repeating anything. OWC doesn’t automatically repeat changes.

### Follow a crawl

In builds from `main`, open **Crawls → New crawl**. Enter `example.org/*`, set the capture limit to `1000` and review the starting address if you need one. A crawl can finish below the limit. You can leave the form and follow the [recorded progress](#check-crawl-progress) before any page is indexed. **Cancel request** belongs to a request this app still has open, not to the selected row. Selecting another crawl never cancels it. Disconnecting loses that control and does not stop an accepted crawl.

**All crawls** starts with active crawls, then the newest. It includes requests from the command line and other peers. **My crawls** keeps only those started by your [fleet](glossary.md), not every crawl you helped fetch. Neither changes the connection. Search for part of the pattern, pick a status or click any heading to sort the matches. Click again to reverse the order. **Previous** and **Next** move 25 rows at a time. Changing a filter or the order returns to page one.

Select a row to see its starter and copy its crawl ID. Use **Hide crawl details** to give the list the full width. Select a row or use **Show crawl details** to reopen it. **Yours** marks peers in your fleet. Click a peer ID to copy it. Crawl times in the app are local. Point at a time for the precise timestamp. **Saved** counts confirmed archive writes; **Indexed** includes recorded parse errors. **Last update** is the last change of state or confirmed progress, not a heartbeat. A stopped starter can leave an active record. Check the time and any incomplete lookup warning. **Crawl again** fills in the recorded pattern and limit for review. A separate starting address and failure reason are not in shared summaries. **Starter logs** opens recent logs when connected to that starter.

**Activity** groups indexed captures and distinct fetching peers by recorded fetch time, not who was online. With more than one interval, the two charts have separate vertical scales and share a time axis. Click either label to hide or show that chart. Point at an interval or use the arrow keys to compare its counts with whole-crawl totals under **Participation**. A fetcher counts once across intervals. The starter need not have fetched anything. Check [coverage](schema.md#coverage-and-remote-work): a completed crawl does not promise successful responses, accessible pages or backups.

**Captures** previews the latest 15 matches. Filter by HTTP outcome, including **No response**, and combine it with **Flagged only** to find, for example, a flagged `200`. **Open in SQL** prepares an editable query for that crawl and those filters, limited to 1,000 rows. Review it and choose **Run**. Return to **Crawls** on the same connection and network to keep your list filters, order, page and selection.

**Refresh** updates the list. On a shared network every list refresh reads the summary history up to the lookup budget, even on the first page. Only selecting a crawl asks for capture details. The app checks them again after 30 seconds if progress changes. Choose **Refresh captures** to check sooner or retry a failed lookup. Combining activity can transfer a row per matching capture between peers even though the app receives only grouped counts. The chart uses up to 80 intervals and reports an error rather than partial totals above 8,192 interval and fetcher groups. If the capture lookup fails, the recorded progress is still available.

### Explore indexed pages

In builds from `main`, **Explore** follows one branch of the indexed data. **Query** can compare many branches. Neither fetches a website. For example, suppose you’ve already collected pages from `north.test` and `citysound.test`:

1. **Sites.** Search for `north.test` or a host such as `www.north.test`. Both open the same site. For a partial name, choose a suggestion. Only sites with indexed pages appear. Open the centre straight away or wait for its outgoing links. Up to 15 other sites with [pages](schema.md#pages) appear, ranked by how many different normalised URLs on `north.test` linked to each across indexed captures. Ties use site name. Multiple hosts, repeated links, captures of the same URL and copies don’t add votes. Each arrow shows the number of distinct source URLs. Larger circles mean more source URLs. Point to a site or use Tab to see the exact count when a large number is shortened. Drag to move a site, or click it or press Enter to open its pages. One site on its own is a valid result.
2. **Pages.** Choose `citysound.test` to see **its** pages. Expand a host, then `products/`, then select the full URL ending in `/speaker`. The tree groups URL paths, not a publisher’s sitemap. Only searching changes the centre.
3. **Captures.** Open a time to inspect that attempt. Times are local, newest first. Point at a time for the exact timestamp. History includes failures, flags and redirects, even from different crawls. **Changed** and **Unchanged** compare the kept document bytes with the next older entry in the list, when both fingerprints are available.
4. **Elements.** Expand the DOM or JSON with the arrows, or select a cell by column number. CSV and TSV start at row zero, without assuming a header. Captured markup and links are text. Large sets of attributes are marked as omitted. Long text, JSON values and cells show a preview of up to 2,048 characters. If parsing failed, look for the reason above the elements.

For example, choose **Embedded JSON**, expand the top value and `product`, then select `"price": 129`. **Find matching paths in SQL** opens an editable draft for that path across captures on `citysound.test`, not just this product, price or date. Array positions can differ; the results include the actual indices. Selecting a tag matches elements with that name; selecting a cell matches its column. Opening a draft replaces the previous editor contents and cancels any running query. Review the draft, then choose **Run** for up to 100 rows. **Back to Explore** returns to your selection.

Use Tab and Enter to choose items. Selecting an element with the keyboard moves focus to **Find matching … in SQL**. Click any strip on the left to return, or press Escape to go back one layer. **Next** and **Previous** move through large branches, histories and documents 50 rows at a time. Tables keep the same columns in view as you move through rows. Use **Previous columns** and **Next columns** to move 12 columns at a time. Changing connections clears your selection.

Each lookup has its own [coverage and limits](schema.md#coverage-and-remote-work). Branches share the coverage shown above them unless their own result says otherwise. Different coverage appears beside the affected branch. Check for indexing gaps before interpreting an empty result. Suggestions and checking whether destinations have pages can require metadata from across the network, even though the desktop receives only a few names. If that second lookup fails, you can still open the centre. Use **Try again** or repeat the search to check again. **Refresh** updates only the visible Explore layer. Return to Sites to refresh the graph.

## Where the first copy goes

In builds from `main`, each fetching peer tries to keep the original locally first. It keeps it if it would accept the same capture from a neighbour: it has `storage:archive` enabled, has enough disk space and memory, and its writer becomes available within five seconds. A low memory estimate can rule out a local save even if the disk has room.

Otherwise it checks current contributions for `storage:archive` and enough space, preferring peers that have confirmed earlier writes. If none qualify, it can ask one neighbour for a suggestion. It sends the signed capture to **one** receiver. That peer also waits up to five seconds for its writer. An incoming transfer keeps the writer busy until the transfer ends, so a second capture can time out even if there’s enough space. The receiver checks permission, space, the fetching peer’s signature and the original body before confirming a durable write. This isn’t a backup yet.

For example, on a computer with room for SQL but not an archive, set `peer/contribution.json` to `{"roles":["compute:sql","storage:index"]}`. [Invite or join](#invite-another-computer) a trusted computer with archive space. Wait for its contribution in `owc status`, then try a page you may share:

```sh
owc crawl https://example.com/terms --limit 1
owc logs --limit 20
```

Leave space for the starter’s queue and temporary files outside `disk_bytes`. The queue records progress and any archive checks still due, not a second copy of the pages. OWC removes it on completion or if the starter cannot place its own capture with an archive receiver. Check `owc status` **on the archive peer** for later copies.

Archiving doesn’t wait for indexing. A request line or SQL row doesn’t prove the original was saved. Check the crawl result and the `archive` entries in the starter’s logs. `fetcher` tells you whose logs to check for the request and indexing:

- **Confirmed**: the crawl counts the capture. The logs give its `capture_id` and the ID of the peer that kept it.
- **Failed**: the crawl stops without counting the capture. After a local write error or a helper’s failed save, fix the problem and repeat the command to carry on from the saved queue. If the starter itself needs a receiver and nobody contributes space or the receiver refuses, repeating the command starts a new crawl.
- **Unconfirmed**: a write may have succeeded but the reply was lost. Bring the same receiver back online, then repeat the identical crawl command. The starter checks the same `capture_id` with that receiver, even after a restart. A helper that reported the lost receipt needn’t be online unless it is also the receiver. It doesn’t fetch the page again to resolve the write. If the receiver never returns, that command remains blocked. A different pattern, starting address or limit starts a separate crawl, not a retry of this capture. Repeating a *finished* crawl makes a new capture instead.

### Where to query a capture

Look for `index` entries with the same `crawl` and `capture_id` in the fetcher’s logs. The archive and index peers can differ. You can [ask from either](#ask-from-any-peer).

- **Pending**: work is queued or no writer accepted the capture. Check `problem` for a full queue, an incomplete lookup or a refusal. An archived capture can stay missing from SQL until a peer [checks the sealed file](#fill-gaps-from-sealed-archives).
- **Accepted**: `peer` identifies the writer that saved the SQL input. It still needs to build the rows. From any member, [query the headings](#read-headings-while-a-crawl-runs) for this crawl. You don’t need to wait for the WARC to seal. Check the capture ID as well as the URL: a later capture has a new ID.
- **Unconfirmed**: the writer may have accepted the capture. Check that peer for the ID. OWC doesn’t try a second writer after losing a receipt. Repeating a finished crawl fetches again, not just reindexing the earlier capture.

The fetcher signs once. It looks for the writer of the matching [parsed history](#find-parsed-parts-before-running-sql) for this parser version, not just a peer with a readable copy. With no match it prefers a willing local writer, then neighbours with enough space, favouring past confirmations. Concurrent arrivals at one fetcher can share the first choice. A newer signed seal can replace an older open description from the same writer if it covers at least as many committed inputs and ready results. The fetcher still prefers that writer for the same history. Only peers advertising the new version count as its holders. If a publication changes the branch during lookup, the fetcher checks the directory again before sending the capture. If the new branch arrives before its signed description or another publication overtakes the lookup, the fetcher allows up to five more checks with increasing delays. All checks share the original deadline and lookup budget. A persistent mismatch leaves indexing pending. A refusal before assignment can send a capture elsewhere without displacing the history writer for later captures. A new member that can’t reach the directory leaves indexing pending rather than assuming there’s no history. Separate crawls can create overlapping histories on different peers.

A remote writer receives the signed response directly, checks it and saves the metadata and compressed text. It doesn’t need the WARC. The fetcher still looks for links to follow. There’s no network transfer for a local write. When the fetcher keeps both jobs for the same site, the index reads the original through a checked WARC offset instead of storing the text twice for live indexing. A sealed parsed collection needs its own compressed text. If both jobs go to the same remote computer it receives the signed capture twice, once for each purpose.

Up to 32 live deliveries share a 128 MiB allowance for captures in flight. A lookup has ten seconds. OWC tries at most three eligible writers, one at a time, moving on only after a clear refusal or failure before transfer. Each writer can take up to five seconds to become available. A stalled transfer has a one-minute limit. A peer stopping with work still queued can leave captures pending. If it stops while waiting for a receipt, it reports the capture as unconfirmed.

### Fill gaps from sealed archives

In builds from `main`, leave a peer with the original or a verified replica running. It needs `storage:archive`, CPU, memory and space for progress. A writer needs `storage:index` and enough room for the input and tables. Leave `compute:sql` on for other peers to find and check its rows. On one computer the defaults cover all three. **Don’t repeat a finished crawl to fill a gap.** That would fetch the pages again.

Suppose you saved 1,000 captures but the live writer indexed only 997. Once the file seals, its holder checks capture IDs, not URLs or counts of headings. It sends just the three missing signed captures to a writer if one is needed elsewhere. The writer verifies the fetching peer’s signature, ID and body, then builds the same tables as for a live capture. The website, fetcher and starter can all be offline if the necessary holders and directory peers are still available. You don’t need to run a query to start a check.

Run `owc logs --json --limit 30` on the archive holder. Look in `fields` for:

- `index_check`: `segment` is the sealed file hash. `checked`, `confirmed` and `accepted` describe **this batch**, not the whole crawl. An `accepted` input is not a confirmed result. `outcome` stays `pending` until every capture has a published result for this `parser`. A recorded `documents.parse_error` and a page with no `h2` both count as results. For a pending file, `retry_after_ms` gives the minimum wait in milliseconds. If a batch can’t finish, `problem` says why. Zero means the next pass can start without an extra delay.
- `index_repair`: look up `capture_id`, `crawl` and `peer` to find the writer and [query the capture](#where-to-query-a-capture). A missing receipt is `unconfirmed`. A stale description, unreachable holder or incomplete reply leaves the affected captures for another check, not another copy. Check connectivity, roles and free space if progress stops.

The holder checks on start, on sealing and periodically, up to 128 captures per file per pass. It asks the [parsed directory](#find-parsed-parts-before-running-sql) and checks each relevant history in batches, even when there are more than 12 histories. A [sealed parsed copy](#query-a-parsed-copy) can confirm the captures it holds, even before this peer publishes it. A partial copy can’t prove that another capture is missing. The holder asks other copies about unresolved IDs.

If the branch or the writer’s version changes during a check, the holder looks up the signed descriptions again and rechecks the batch within the same lookup budget, allowing up to ten seconds for refreshes. A failed refresh preserves confirmed results but doesn’t authorise another delivery. A running SQL query keeps its own selected versions. If the holder still can’t verify an input, it leaves it pending rather than guessing that it’s absent.

A 30-second claim on the file and parser version helps replicas divide the work. It isn’t a lock. A second holder schedules its next check for the reported expiry. Other files can proceed. A changed version or busy peer gets short retries. If a whole pass makes no progress repeatedly, the wait increases up to ten minutes. Acceptances and new confirmations across the file reset that delay.

For both live and recovered captures, the writer checks the signed bytes before registering itself with up to two directory peers for the site. This costs a local write or a network exchange per directory peer. They keep the writer against the parser version and a separate BLAKE3 hash of the signed metadata, not the capture itself or a job to run. Knowing the public capture ID alone isn’t enough to reserve its writer. The assignment doesn’t expire with the claim: a lost receipt or a stopped peer doesn’t prove the writer has no rows. Bring that writer back online rather than making a second copy. The writer checks for an existing ID before appending. Use matching builds across the network.

When upgrading an existing network, bring the old writers online to publish their histories before relying on automatic repair. Older builds didn’t record writer assignments. A history that disappeared from every directory before the upgrade can’t be distinguished from a capture that never reached a writer.

Progress under `peer/index/checks/parsed-v<version>/` survives restarts. **Complete** means the outcomes were confirmed, not that a holder is still online or that this computer has all the rows. A build with a new parser version checks the same sealed originals independently. It doesn’t use earlier results as answers, change capture IDs or rewrite the archive. Allow room for the new index alongside the old one.

## Check for another copy

For a new network the defaults are equivalent to:

```sh
owc network create --name 'Nordic news' --copies 2 --max-age-seconds 900 --offline-grace-seconds 86400
```

The copy count **includes the original**. It applies separately to each WARC, sealed parsed part and crawl record. A target of 1 means no backup. It still needs a receiver if the fetching computer can’t keep the original. These settings apply to the whole network; joining peers receive them in the signed invitation. There’s no size setting. For archive and parsed copies, OWC prefers a fleet not yet represented among otherwise comparable willing holders. Copies in one fleet still count. More fleets don’t raise the target or prove the storage is independent.

On a peer with local archive space, try `owc crawl https://example.com/terms --limit 1` with a public address you may collect and share. Run `owc status`. A finished crawl isn’t a backup. In a fresh network with a target of 2, look for these changes:

- **1 open (pending)**: the original is saved locally. This says nothing about SQL readiness. Leave the peer running to seal the file even when idle.
- **1 under-replicated**: the file has sealed but fewer than two distinct peers have confirmed readable copies. Keep the original. Invite a second peer or check its contribution, free space and connectivity. OWC retries automatically.
- **1 protected**: two or more distinct peers including this one confirmed copies. In a two-peer network you can now stop the first peer and [read the copy on the second](#read-a-saved-response-offline), even without the site. With more files, check for **no** open, under-replicated or unknown files before relying on this.
- **Unknown**: a check is pending, a file failed verification or no known daily index answered. This isn’t evidence of zero copies or of protection. `owc status --json` shows `peer.protection` and `peer.archives`; `null` means no current result.

These counts are for files on this computer, not a network census. Status updates one file at a time. It shows the age of the oldest result (`oldest_check_seconds` in JSON) and treats results three minutes old as unknown. When checking a collection after a restart, OWC prioritises newly sealed files before rechecking older ones.

**Offline copies** are previous confirmations still within the grace period that couldn’t be checked, not currently available copies. An expired contribution doesn’t prove deletion. Each holder checks on sealing, when contributions change and about once a minute. It gives an unreachable holder 24 hours by default from the first failed check, including time across restarts, before replacing it. A first missing copy doesn’t wait. A holder that returns can confirm its file again. Concurrent repairs can leave extra copies.

### Query a parsed copy

In builds from `main`, try this with two trusted peers and a target of 2. On Alice, crawl a page with a heading, for example `owc crawl https://example.com/terms --limit 1` using a site you may collect. Wait for the **parsed parts** line of `owc status` to show one under-replicated part. On Bob, join with `--no-start`, [enable just `storage:index` and `compute:sql`](#limit-your-contribution) and start the peer. There’s no copy command. Wait for Alice to show one protected parsed part, no newer unsealed captures and two SQL-ready copies. Archive protection can still show a shortfall.

Run this on Alice and then on Bob while both are connected:

```sql
SELECT c.capture_id, c.url, c.observed_at, d.text, t.text AS document
FROM captures c JOIN dom d USING (capture_id) JOIN documents t USING (capture_id)
WHERE c.site = 'example.com' AND d.name = 'h2'
ORDER BY c.observed_at, c.capture_id;
```

If the copy covers the published view, Bob checks coverage and reads local files, not the website or a WARC. Disconnect Bob and restart him: SQL now reports incomplete coverage rather than presenting the saved copy as the whole network. Separate captures keep their own IDs. The copy includes signed capture metadata and compressed document text, not the original HTTP response. It doesn’t add a WARC. Different parts can end up on different peers. [Check coverage](#find-parsed-parts-before-running-sql) before drawing conclusions from an empty answer.

`owc status --json` reports `peer.parsed` separately from `peer.archives`. `local_captures` counts checked sealed captures here; `open_captures` counts captures at the writer not yet in a sealed copy. `protected`, `under_replicated` and `unknown` refer to parts, not captures. `confirmed_copies` sums distinct holders per part, including previously confirmed holders that couldn’t be reached. `reachable_copies` counts holders that answered, even if they disabled SQL. `ready_copies` counts those that checked out now; `offline_copies` counts those still in the grace period. A missing or expired check is unknown, not zero. A surviving holder can replace a missing copy after the same offline grace as for WARCs.

A capture waits for all its tables. If only its links are still open, the writer can answer locally but the copy won’t show even its heading yet. Whole sealed files travel unchanged. Where one sealed file also contains incomplete captures, the writer saves just the complete rows in sealed Arrow without parsing again. Holders exchange a signed file list, reuse verified files and transfer only missing content. Allow space for the file list, text and temporary files as well as the tables. Replacement files, including the children of a split, become visible together; running queries keep their earlier files.

If Bob misses an update, his previous complete copy stays on disk. It can’t stand in for a newer published view. Once he learns of a newer signed version, he reports the gap instead of sending the old part for repair. He can catch up from Alice or another holder, even if the copy target is already met. If nobody has the new files, coverage stays incomplete. Don’t delete the earlier copy.

### What gets copied

The [local tables](#read-headings-while-a-crawl-runs) share the archive’s maximum age, not its file boundaries. In this build, the writer appends complete captures to one open WARC per [piece](glossary.md). Each site is one piece. Two crawls of the same site can share a file. A redirect to another site puts the next capture in that site’s file, even when both captures belong to the same crawl. Collecting a few pages from each of many sites can leave many small files.

In the ranking experiment, use **test sites only**. The first holder in the site’s ranking is the dispatcher. Ask any peer to crawl a site: it sends the request (a *want*) to that dispatcher. Overlapping wants share a temporary SQLite queue and a fetch of the same address. Only matching links are followed. A link to another site costs one place before it is sent to the other site’s dispatcher. That dispatcher fetches the linked page but follows no further links for this want. For example, in the test world, `owc crawl 'http://*.test/*' --from http://status.test/redirect/other-site --limit 2` collects the redirect and its destination. A missing dispatcher or lost reply leaves the want partial; the place is not used again. A helper returns the signed capture and links, keeping no copy. The dispatcher writes the capture and the other holders follow its file.

The dispatcher keeps a starting page and counts it towards `--limit` only if its address matches the pattern. For example, `owc crawl 'http://news.small.co.uk/item*' --from http://news.small.co.uk/ --limit 3` reads the front page for links and leaves all three places for items.

If the starting page is flagged and the pattern contains `*`, OWC also tries the starting host’s front page once, unless it already started there. In the test world, `owc crawl 'http://news.small.co.uk/story/*' --limit 3` keeps the 404 at `/story/`, reads `/` for links and keeps two stories. If there are no matching links, the crawl finishes with just the 404. A request for links alone still counts towards the site’s pace.

With the ranking experiment on, wants, loans and offers to the same peer share a connection. A peer starts at most four frontier connections at once, one per destination. Queuing does not use up the time allowed to connect or lend an address. `owc crawl --file sites` reports a failed want as soon as it fails, naming the pattern. The other wants carry on. The command exits unsuccessfully if any want failed.

**What a site owner can expect.** With one dispatcher, all wants and fetchers together send a site at most **N requests in any sliding second** for loans answered or expired normally. Set N when creating the network, for example `owc network create --site-requests-per-second 10`. Invitations carry the setting. The default is 100. Check `peer.protection.site_requests_per_second` in `owc status --json`; a missing field means 100. Separate sites have separate limits. At 1, requests cannot overlap. At higher settings the dispatcher spaces starts out, but requests can overlap or arrive together on different connections.

Each request occupies one of N places until a second after the dispatcher receives its answer, or a second after an unanswered loan expires. At 50 ms from admission to answer, 100 places allow about 95 requests a second (100 / 1.05), before other costs. Slow replies and errors increase the delay. A `Retry-After` on a 429 or server error can hold new starts for up to 15 minutes. This cannot recall work already lent.

**Exceptions.** A fetch made after its loan expired can add one request per late loan. There is no fixed bound on how many such requests could arrive together. A peer can lend addresses as soon as its board names it the site’s dispatcher, even at startup or while loans from the previous dispatcher are still out. A helper refuses work from a dispatcher its own board does not name. Each dispatcher keeps the pace by itself. For as long as groups of peers disagree, a site can get N requests in a sliding second from each group that names its own dispatcher. There is no fixed bound on the total, and several groups may ask for the same page. If the dispatcher changes or stops, ask again: the queue and wants are not backed up. Check captures by address and time, not by crawl ID. This mode has no lasting crawl record. Outside the experiment, the [shared crawl](#share-a-crawl) above is unchanged.

Holders also check one site at a time, waiting ten seconds between sites. With 1,000 sites and reachable holders, expect the last match shown with an answer to be about three hours old at most on a quiet network. A failed check or a long transfer can make it older.

When the ranking changes, a displaced peer keeps the whole site until there is no open file and every current holder has confirmed every sealed file by hash. If Iroh has no address for a holder, the peer can ask for [recommendations](#what-others-learn). A recommendation can supply an address, never a different holder. If the connection fails, look for `keeping site until holder confirms` in `owc logs`. On a quiet site the extra copy can stay until the holder reconnects or the ranking changes.

If the dispatcher changes, the new dispatcher can take a new crawl straight away. Before writing its first capture it seals any open copy it was following. A holder switching to the new file also seals what it has if it cannot finish the previous file. A holder whose board still names the old dispatcher can refuse the new file without stopping the crawl. Until the boards agree, a capture may have fewer copies. If a holder returns to a file it has already sealed, the dispatcher seals that file straight away so the holder can fetch it by hash. The dispatcher also seals early to take a missing sealed file from another holder.

If a dispatcher stops and no new file takes the place of the old one, the holders use the file’s existing age limit. The first reachable holder with a copy asks for the other copies’ lengths and takes the missing bytes from the longest it can reach. A holder on its own seals what it has. When the holders meet again they keep **all** the sealed files, including a longer copy the original dispatcher brings back. This can use extra space, but a question counts each capture ID once. A capture that reached only the stopped dispatcher is unavailable until it returns.

Each WARC seals at the first of its compressed size target, 15 minutes from the first write by default, or midnight UTC. A capture in progress finishes first. Later captures and restarts don’t restart the clock. If the peer was stopped, it seals overdue files when it starts. The deadline is for sealing, **not** completing a transfer.

Each file starts with a target of one minute’s estimated upload, or 64 MiB without a reading. OWC takes the smaller of this estimate and one sixteenth of the free space on the data filesystem, then bounds the result to 1–256 MiB. The `disk_bytes` cap affects whether you can accept a capture, not this sealing target. OWC never splits a capture.

Each holder tries to fill only the shortfall, preferring willing neighbours that have confirmed files before and have enough space. Iroh Blobs transfers the sealed file. The receiver checks its BLAKE3 hash, signed captures and bodies, then confirms only after saving it durably. A retry can confirm an existing file without another transfer or another capture. A second copy costs one file’s worth of transfer and disk space, plus verification, indexes and protocol overhead.

Peers keep a small address book of index peers. Up to two willing index peers per lookup keep signed receipts in `peer/index/archive/<original-day>/<file-hash>`. They needn’t hold the file. Checking a file asks for that entry, not all the day’s files. A receipt records possession, not whether the holder is reachable now. If a holder reports that it can no longer verify the file, its signed update removes it from lookup results. The index keeps the latest signed statement per peer so an older receipt can’t reinstate a missing copy. If all known index peers disappear or stop serving the index, holders still check copies and fill shortfalls using their saved receipts. Status stays unknown until an index answers. After the grace period holders can rebuild the entry on another willing index peer.

## Protect the evidence

Back up the data folder with the peer stopped. Losing a disk can lose your only copy. Fetching a page again observes a new moment, not the earlier one. Protect the folder: anyone who copies the private key can sign as your peer. The same Iroh key identifies the endpoint and signs captures. If `peer/peer.key` is missing, damaged or doesn’t match the saved identity, startup fails. Restore the original from backup; a new key cannot recreate it. Protect `peer/network.json` (the network secret), `peer/fleet.key` (the fleet secret) and `peer/fleets.sqlite` (signed fleet bindings and removals) too.

A signature identifies the signer. It doesn’t prove the fetch happened as recorded or that the page still says the same thing. Check [coverage, freshness and provenance](schema.md#coverage-freshness-and-provenance) before drawing conclusions.

## Read a saved response offline

In this build, look in `peer/archive/YYYY-MM-DD/` for your sealed files or `peer/replicas/YYYY-MM-DD/` for copies. The day is when the file opened in UTC, not the transfer date. Each `.warc.gz` is named by its complete BLAKE3 hash. Sealing renames the `open-` file without rewriting it. Files written by earlier builds stay intact, even if they contain several sites. Back up the whole folder, including `peer/locations`, `peer/parts` (offsets, signed SQL inputs, checkpoints and parsed index manifests) and `peer/index/parsed` (parsed tables). Archive copies contain the WARC, not those tables. Keep `peer/index/outgoing-v…` and `peer/index/copies-v…` too: these are the sealed parsed collections prepared here or received from other peers. The transfer cache isn’t needed to query them.

After a parser change, older collections still count against the disk limit. OWC releases its own older exports only after checking a complete replacement. It keeps copies received from other peers: they may be your only copy. They count as unknown, not as current SQL tables. Keep a backup and the matching build to read them.

This build refuses older per-site WARC, Arrow or Parquet archives. Leave the old folder in place and use `owc --data /path/to/fresh-folder network create` to start a separate collection.

A complete fetch has linked WARC 1.1 metadata, request and response records, each compressed separately. The response body is what the HTTP client received **before** decoding `Content-Encoding`, even for binary files. This is not a packet recording. OWC represents the exchange as HTTP/1.1, reconstructs the host and status line and leaves out transfer framing already removed by the client. The signed capture includes the client’s headers, including repeated values, and a separate hash of the original body. OWC doesn’t infer the fetching country from the site’s address.

For example, on a stopped copy, use Python with `warcio` installed. Replace the file name and address with your own. `raw_stream` reads the body without undoing the site’s gzip compression:

```python
from pathlib import Path
from warcio.archiveiterator import ArchiveIterator

with open('example.warc.gz', 'rb') as archive:
    for record in ArchiveIterator(archive):
        if record.rec_type == 'response' and record.rec_headers.get_header('WARC-Target-URI') == 'https://example.com/terms':
            print(record.http_headers)
            Path('terms.body').write_bytes(record.raw_stream.read())
            break
    else:
        raise SystemExit('No complete response for this address in this file')
```

The default limit is 24 MiB both before and after gzip decompression. A refused, interrupted or over-limit fetch has metadata but no complete response. Check `captures.flags` in the [SQL reference](schema.md#captures). A complete HTTP error response, such as a 404, can still have a body. Keeping binary files uses extra disk space.

## Check the collection

After a crash, an error message or restoring a backup, start the peer and run `owc doctor`. Starting the peer recovers an interrupted append first: it discards an unconfirmed tail and keeps every capture that was confirmed. You don’t need to run anything by hand.

`owc doctor` asks the running peer to check, without stopping crawls or SQL:

- every signed capture and response body in this peer’s WARCs, including originals it kept for other peers
- the local SQL inputs
- each SQLite file in `peer/index` with SQLite’s integrity check
- the BLAKE3 hash of each sealed WARC, replica and sealed parsed file

It also lists each sealed file’s confirmed copies from the peer’s most recent protection check, against the network’s copy target. It doesn’t contact other peers for the report. A holder that has a receipt but didn’t answer recently counts as unknown, not lost. A file without a recent check shows `copies unknown`. Fewer confirmed copies than the target is a shortfall, not damage. Peers contributing storage fill it.

The report ends with `healthy` or a list of problems. Each problem names the file or part and the next step. The command exits with a non-zero status if there is a problem. `owc doctor --json` gives the same report as the control socket. Its `captures` field counts signed captures checked in the archives.

If the doctor reports damage, keep the data folder as it is, stop the peer and check your backup. Don’t move, truncate or delete files to make the report pass.
