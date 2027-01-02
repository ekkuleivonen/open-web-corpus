# Running a peer

A peer is one running copy of OWC. It uses your internet connection. You can ask about a capture from any computer in the network. Another computer can keep the original. Start in [solo mode](getting-started.md) before joining or sharing a network.

## Before you crawl

Only collect public pages you have permission to crawl. **OWC does not check `robots.txt`.** It renders public pages that run JavaScript in its headless browser, and never logs in, pays for access or bypasses bot challenges. Blocked, login-walled, paywalled or empty-shell responses are archived flagged and excluded from `pages`.

Sites see OWC’s name. Plain requests send `OWCBot/<version>` with a link to this project. The headless browser sends the same name and link together with the Chrome version it runs, because some pages leave content out for a browser they don’t recognise.

Sites see your connection’s address. Blocks and challenges can affect everyone sharing it. Complaints may reach your connection provider. Each [dispatcher](#share-a-crawl) adjusts its crawl pace dynamically per site based on latency, errors and rate-limiting (a browser render issues subresource requests in addition to the page fetch). While peers disagree about who dispatches a site, each of those dispatchers paces the site independently. Don’t rely on OWC to slow down across all sites if your connection is blocked.

## Use the command line

Use `owc --help` and `owc <command> --help` to check your installed version.

| I want to… | Command |
|---|---|
| Start in [solo mode](glossary.md) without networking | `owc network create --solo` |
| Create a network (or promote a solo peer in place) | `owc network create --name 'Nordic news'` |
| Save my fleet secret | `owc fleet backup <file>` |
| Invite another person into the network | `owc network invite` on a running peer |
| Accept either invitation | `owc join` (hidden paste) or `owc join --stdin < desktop.invitation` |
| Add another computer of mine | `owc fleet add user@computer` over SSH, or `owc fleet invite desktop.invitation` and transfer the file privately |
| Remove one of my computers | `owc fleet remove <peer-id> --over user@computer` on another of them |
| Recover my fleet | `owc join --fleet-secret my-fleet.key` with a network invitation |
| Start a stopped peer | `owc peer start` in the background or `owc peer run` in the foreground |
| Check on it | `owc status`, or [`owc logs`](#read-the-logs) for recent events |
| Ask for a crawl | `owc crawl 'example.com/*' --limit 10`. Choose a starting page with `--from` or supply patterns with `--file`. |
| Browse or search saved pages | `owc query 'example.com/terms'` or `owc query 'site:example.com pricing'` |
| Ask a question | `owc sql 'SELECT count(*) FROM captures'` or `owc sql --file question.sql` |
| Manage views | [`owc view list`](#save-a-view), `owc view show <name>`, `owc view save <name> <sql>`, `owc view delete <name>` |
| Expose your peer as a stdio MCP server | [`owc mcp`](#ask-with-an-ai-harness) (add `--read-only`, `--no-crawl` or `--no-views` to restrict write tools) |
| Stop without deleting data | `owc peer stop` |
| Hand over the pages and delete this computer’s peer | [`owc peer delete`](#reinstall-change-network-or-uninstall) in a terminal |
| Check that the collection is healthy | `owc doctor` on the running peer, or `owc doctor --json` |
| Install this release’s browser | `owc browser install`. The installers already do this. |
| Check for or install an OWC update | `owc update --check` or `owc update` (add `--json` for structured output) |

A computer runs one peer, in one network (or in [solo mode](glossary.md) before joining a network). Its data folder is `~/.local/share/owc` on macOS and Linux, or `%LOCALAPPDATA%\owc` on Windows. `owc status` starts with the network’s name and how many peers are on its board, for example `Nordic news · 1f3a9c0d7b2e · 3 peers on the board` (or `Solo mode` before you join a network), followed by short 12-character IDs, your contribution in human units and neighbours. Add `--full` for full 64-character IDs and every known peer, or `--json` for structured output. From solo mode, `owc network create --name 'Nordic news'` promotes the peer into a new network in place with the same IDs and data. `owc join` [moves this computer](#move-to-another-network) to the network you were invited to, and your pages and saved views come along. `owc network create` on a peer that is already in a network, and `--replace` on either command, [hand over its pages](#recognise-remove-or-recover-peers) and delete the old peer. With `--yes` this needs `--replace`. If the folder holds data this build can’t read, OWC normally keeps it in `older-data/` in the same folder and starts fresh. Deleting unreadable data requires an explicit choice to discard it. Use `owc --data /path/to/folder` before each command only for a temporary peer, such as an [isolated trial](getting-started.md#run-an-isolated-trial). A name is a display label, not a way to select a folder or join a network.

Quote patterns so your shell leaves `*` alone. Use `example.com/a` for one address, `example.com/docs/*` for a path or `*.example.com/*` to include subdomains. A crawl follows matching links. It may miss unlinked pages or finish below the limit.

If you write `owc crawl '*books.toscrape.com/*'`, the command exits unsuccessfully before sending a request. It tells you that a `*` in the host must be followed by a dot and offers two fixes: `books.toscrape.com/*` for that host alone or `*.books.toscrape.com/*` to include its subdomains too.

Closing the terminal doesn’t stop an accepted crawl. Press **Ctrl-C** to stop watching. A saved crawl continues on its dispatcher. If the display falls behind, collection continues. The final line counts all captures and says how many page lines you missed.

### Automatic startup after a reboot

A peer in the default data folder (`~/.local/share/owc` on macOS and Linux, `%LOCALAPPDATA%\owc` on Windows) starts by itself after a reboot or sign-in. There is no separate setting to turn it on or off:

- **Linux:** starting the peer writes and enables a systemd user service (`~/.config/systemd/user/owc.service`). OWC also tries `loginctl enable-linger` so a headless server starts its peer before anyone logs in. If your system needs an administrator’s permission for lingering, OWC still enables the service for login and prints the `sudo loginctl enable-linger <user>` command to run.
- **macOS:** starting the peer writes and loads a LaunchAgent (`~/Library/LaunchAgents/org.openwebcorpus.owc.plist`) so it runs whenever you log in.
- **Windows:** starting the peer writes a per-user `OpenWebCorpus` entry under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` so it starts whenever you sign in, with no Administrator rights needed.
- **Without systemd:** in containers and other environments without a systemd user session, OWC starts in the background as usual and notes that it will not start by itself after a reboot.
- **Custom `--data` folders:** temporary and trial peers using `--data` never create, change or remove boot services or login entries.
- **Crashes vs stopping on purpose:** on Linux and macOS, the service restarts the peer automatically with backoff after an unexpected crash. Stopping the peer deliberately with `owc peer stop` (or **Stop** in the desktop app) stops and disables the service or login entry so it stays stopped across reboots until you start it again.
- **Updates, deletion and uninstall:** `owc update`, the installers, desktop app updates and automatic fleet updates keep the service or login entry pointing to the installed binary and restart the peer so only one peer runs. `owc peer delete`, `--uninstall`, and uninstalling on Windows stop the peer and remove the service file or login entry completely.

### Read the logs

`owc logs` asks the running peer for its recent events and prints one line each, oldest first: the time, the level (`ERROR`, `WARN`, `INFO`, `DEBUG` or `TRACE`), what happened and its details.

Lines that involve another peer name it, so you can follow a capture across computers by reading each peer’s logs. `--limit` chooses how many events, from 1 to 250 (default 250). `--level` shows only events at a [log level](glossary.md#reading-and-desktop) and above, for example `owc logs --level warn` for warnings and errors; the limit counts only those. `--json` prints the same events newest first, as `{"version":1,"peerId":…,"entries":[{"id":…,"fields":{…}}]}`. Each entry’s `id` stays the same while the entry is kept. If the peer is stopped, start it first; the logs are read through its private control socket.

The peer keeps its logs in `peer/logs/`, readable only by you, with one file per day named like `logs.2026-12-23.jsonl`. It keeps the 7 newest files and deletes older ones. By default the peer writes `INFO` and above from OWC and `WARN` and above from the libraries it uses, except the browser driver’s messages about browser events it does not recognise and routine connection or relay rate-limit chatter from Iroh. To write more, start the peer with [`RUST_LOG`](https://docs.rs/tracing-subscriber/latest/tracing_subscriber/filter/struct.EnvFilter.html#directives) set, for example `RUST_LOG=warn,owc=debug owc peer start`.

## Share a crawl

On one computer, alone or after [inviting others](#invite-another-computer), run:

```sh
owc crawl 'example.com/*' --limit 100
```

Ask any peer to crawl a site. It tries the site’s ranked dispatchers in order — falling back past silent peers through the full Dispatch ranking — until one accepts the crawl. Overlapping crawls share a temporary SQLite queue and a fetch of the same address. A matching link to another site costs one place and goes to that site’s dispatcher. It collects the linked page but follows no further links for this crawl. A lost reply can leave a partial result.

**If an address has moved,** OWC follows its starting address to the page, even on another site, for up to 10 redirects in a row. It saves each redirect as a capture of its own under its own site. For example, `owc crawl http://status.test/redirect/other-site --limit 1` ends with **1 page captured after 1 redirect** in the test world. If the redirects never end, come back to an address already tried or end in a flagged capture, it says they do not lead to a page. With a `*` in the pattern, the pattern still decides which links and other redirects are followed. If the starting page has moved outside it, OWC keeps that one page, says where it is and does not crawl the new site. Start a crawl there if you want more.

**What `--limit` counts.** Each address the crawl picks up uses one place, and a redirect passes its place on to the address it points to. An address that fails, or whose redirect leaves the pattern or leads to a page the crawl already has, still uses its place. You never get more pages than the limit, and may get fewer. A crawl also ends early, as **limit reached**, once its list of addresses reaches about 48 MiB. That is several hundred thousand addresses.

The dispatcher tries fetchers in ranking order for each address, including itself. Peers with too little memory for a page come last, and before them peers known to be in a [data centre](#data-centre-addresses). If a fetcher is full and no other takes the page, the page waits and tries them all again. It goes to a peer with a [no-answer note](glossary.md) only when none of the others is full and none could fetch it, or when every peer has a note. Delivery tries archivers with a note last. The fetcher sends the signed capture straight to the first available archiver for that address’s segment. It waits for `Saved` before returning the address, status and links to the dispatcher, not the response body. It needs only the first saved copy, not a second archiver’s reply. The archiver checks the ranking before it saves, so the dispatcher accepts its `Saved` even if their boards differ for a moment. Dispatching needs a little disk for checkpoints, but does not require keeping the archive or building tables.

The dispatcher keeps a starting page and counts it towards `--limit` only if its address matches the pattern. For example, `owc crawl 'http://news.small.co.uk/item*' --from http://news.small.co.uk/ --limit 3` reads the front page for links and leaves all three places for items.

If the starting page is flagged and the pattern contains `*`, OWC also tries the starting host’s front page once, unless it already started there. In the test world, `owc crawl 'http://news.small.co.uk/story/*' --limit 3` keeps the 404 at `/story/`, reads `/` for links and keeps two stories. If there are no matching links, the crawl finishes with just the 404. A request for links alone still counts towards the site’s pace.

Crawls, loans and offers of sealed chunks to the same peer share a connection. A peer starts at most four frontier connections at once, one per destination. Queuing does not use up the time allowed to connect or lend an address. `owc crawl --file sites` reports a failed crawl as soon as it fails, naming the pattern. Crawls for other sites carry on. The command exits unsuccessfully if any crawl failed.

**What a site owner can expect.** With one dispatcher, a site starts gently at up to **10 requests a second** (with up to five cold-start probes in flight) and adjusts live from response latency, error rates and rate-limiting. While a site stays fast and clean under load, its pace can climb up to a hard ceiling of **1,000 requests a second**; when latency rises or server errors appear, the dispatcher cuts the site-wide pace (down to one request every ten seconds, or pausing up to 15 minutes for a `Retry-After` on a `503`). Separate sites have separate limits. The dispatcher spaces new starts out at `1 / rate`, rather than enforcing a strict sliding-second arrival window across overlapping responses, so requests can overlap or arrive together on different connections.

The asking peer dates the crawl. The dispatcher dates loans, captures, checkpoints and the end note. For a loan, the fetcher adds the time from receiving the loan to observing the response to the date the dispatcher sent. The dispatcher checks that the capture falls between lending and receiving the reply, measured on its steady clock. Otherwise it tries the next fetcher.

If the dispatcher’s [clock is wrong](#the-browser-and-a-complete-peer), it stops dispatching. After a small backward correction, the dispatcher reuses the newest date for the site until the clock catches up. It ignores dates more than five minutes ahead, including dates in saved checkpoints. A new crawl after a restart does not know the previous crawl’s newest date for the site. OWC leaves existing dates alone. Different dispatcher clocks can leave captures outside a crawl’s interval.

In-flight concurrency scales with the site’s current pace and expected fetch time (tracked separately for plain HTTP and browser-rendered fetches) so browser rendering is not choked to a fixed slot count while a stalled site cannot stack up unbounded loans. A `429` with `Retry-After`, a blocked capture, repeated `403` responses or repeated local network errors cool down that fetcher for the site so another ranked fetcher can carry on (or, if every fetcher is cooling down, the crawl waits out the cooldown and logs the wait); if several fetchers hit `429`, blocks or network errors in a short window, the dispatcher backs off site-wide too. A lost confirmation can cause a second fetch even if the archive already saved the first capture. A `Retry-After` cannot recall work already lent.

**Exceptions.** A fetch made after its stream failed or its loan expired can add one request per late loan. There is no fixed bound on how many such requests could arrive together. A peer can lend addresses as soon as its board names it the site’s dispatcher, even at startup or while loans from the previous dispatcher are still out. A fetcher refuses work from a dispatcher its own board does not name. Each dispatcher keeps the pace by itself. For as long as groups of peers disagree, each group that names its own dispatcher paces the site independently. There is no fixed bound on the total, and several groups may ask for the same page.

### Find a saved crawl

```sh
owc crawl 'example.com/*' --limit 100
owc crawl list
owc crawl status example.com/<id>
```

When a dispatcher saves the request, the command prints a key such as `example.com/<id>`. Use the key with `owc crawl status` or look up the crawl with `owc crawl list`, newest first. Both check progress without visiting the site. Running the original command again starts a new crawl.

```text
example.com/* · collecting
340 collected · 312 ready to query
```

**Collected** counts captures reported by the dispatcher, including redirects and failed attempts. **Ready to query** counts how many of those captures you can read in the `captures` table. A redirect followed by a page uses one place in the page limit and makes two captures. Each capture counts once, however many peers keep it.

When collection ends, the first line says **finished** or **limit reached**. The second count can still rise. In the example, 28 more captures need to become ready. Collection continues if you close the app or command. Your peer checks readiness when you ask for a crawl or the list. An open **Crawls** screen and an open **Agent** screen showing the crawl repeat the check every few seconds. An Agent waiting to resume also keeps checking. With no one looking or waiting, your peer sends no progress requests. Once collection ends and every capture is ready, it needs no further checks.

If several people or screens ask together, they share one check. Your peer reuses an answer for two seconds. If a check takes more than half a second, you see the saved numbers marked **(last known)** where they still need confirmation. Checks already under way can finish. The next time you ask for the list, your peer checks the crawls that have waited longest first.

If the dispatcher reports **waiting for memory (768 MiB needed, 512 MiB available to fetch)**, no fetcher has enough memory available. The dispatcher says so straight away, then waits for pages already lent and saves its progress, so they aren’t fetched again. A slow page can take about two minutes. The command stays open and follows the crawl when enough memory becomes available. **Waiting for a fetcher** means the dispatcher could not get a fetcher to take the work.

**Waiting for an archiver because a file is damaged (run owc status on the archiver)** means an archiver has paused writes for the site and no other archiver has confirmed saving the capture. [Check the collection](#check-the-collection) on the affected peer to find the file.

The first time you look after a restart or a lost connection, your peer asks the site’s dispatchers for saved progress in ranking order. If another dispatcher took over from an earlier checkpoint, the final count can be lower than the one you saw while collecting. If none can confirm progress, both counts are marked **(last known)**. If no dispatcher answers, you see **waiting for a dispatcher**. A reason such as **waiting for memory** lasts only while a dispatcher reports it. If only the indexers cannot confirm their count, just **Ready to query** is marked **(last known)**.

Only crawls started on this computer appear here. Helping with a crawl started elsewhere adds nothing to the list. The list keeps up to 1,024 crawls within 512 KiB, allowing room for the counts to grow. To make room, the oldest finished crawl with all its captures ready leaves the list. Its captures stay available. If every crawl is still collecting or waiting for confirmation that all its captures are ready, you have to wait before starting another.

Open **Crawls** in the desktop app (Ctrl+4 or Cmd+4) to see the same counts. Choose **New crawl** to start one. Select a row for the activity chart, the peers that made the captures and the latest captures. Choose **failed** to filter the list. **Export** saves every capture matching the filter as a CSV file. Once collection ends, **Crawl again** fills in a new request.

The chart, latest captures, **Open in SQL** and **Export** match the pattern on the starting site from the start through the known end, inclusive. Without an end note there is no upper bound. Their totals can differ from the two counts above. Overlapping requests can match the same captures, and a redirect can take the crawl to another site.

Add `--json` to `list` or `status` for the same fields on each crawl. `captures` and `ready_captures` give the two counts. `last_known` and `ready_last_known` say which counts could not be confirmed. The `state` is `collecting`, `waiting`, `finished`, `limit_reached` or `gone`. The state becomes `gone` only after every ranked dispatcher has confirmed it has no copy in checks spanning at least a minute. A missing reply or a change of dispatchers starts the minute again. Both counts are last known and the Agent resumes once to report the missing crawl. When the crawl is waiting, `reason` explains why.

The dispatcher starts fetching as soon as it has saved the crawl. For example, **saved on 1 of 2 dispatchers** means the request has one confirmed copy. The command prints an update if the second dispatcher confirms while it is running. If it says **only on this computer**, switching it off can leave no copy available.

If the dispatcher stops or hands the crawl over after saving it, the command says **waiting for a dispatcher** and asks the current dispatchers every two seconds for the final report. When the crawl ends, the command prints the result, including how many captures it did not show. If a dispatcher is silent and no other dispatcher can confirm the result, the command keeps waiting. If every ranked dispatcher keeps confirming it has no copy for at least a minute, the command ends with **No computer has this crawl any more.** Closing the command or pressing Ctrl+C stops these checks and leaves the saved crawl running. If the site’s Dispatch ranking is empty, the request ends with **Crawl paused: no dispatcher is available. Its saved progress resumes when one returns.** You don’t need to start another crawl. Use `owc crawl status example.com/<id>` or **Crawls** to check progress later.

If the dispatcher’s clock jumps, the next dispatcher takes over. On a computer working alone, the crawl pauses and says why. Set the clock to the right time and collection [resumes from a checkpoint](#how-holders-keep-a-site) automatically. Pages fetched since the dispatcher last saved its progress may be fetched again.

## Ask from any peer

Try `owc sql "SELECT count(*) FROM captures WHERE site = 'example.com'"` on any peer. For each segment the ranking tries ready indexers first. Peers with a [no-answer note](glossary.md) come last in each group. If a holder is busy, unreachable or has none of the segment’s files, it tries the next, and so on. If some root archivers do not answer and none of the others knows the site, the question fails. Your peer uses its own copy only when its turn comes. Use `WHERE site IN ('example.com', 'example.org')` for several sites. One peer can answer for both. A holder can answer straight after restarting, even while it is catching up.

Read the line below the rows. **1 of 1 peers answered. Coverage: 97 of 100 archived captures. 3 awaiting indexing.** means the answering indexer knows of 100 captures and the question used the 97 already in its tables. This does not count captures it has yet to receive from the archive. For each segment of a named site that was read, **Holder for** gives the peer ID that answered. In the desktop **SQL** view this line appears only when something is missing or there are no rows. Point at the row count to read all of it. If a holder stops during the question, the asking peer tries again without it. **Missing sites** names sites or segments left out of the result, including totals. If none can be answered, you get no rows, not a count of zero.

Try `owc sql "SELECT count(*) FROM captures"` for all sites. Your peer checks its [board](#read-the-board). For both named sites and questions about everything, the ranking skips peers that say they have no tables. If nobody reports tables yet, it tries the usual peers. A peer whose report lacks this field still counts because it might have tables. The ranking leaves out peers with a no-answer note unless they all have one. Everyone answering gets the same Index weights, who is answering and who is ready. For each segment, the first ready holder taking part counts it. If none is ready, the first holder taking part counts it. **3 of 4 peers answered** means the fourth peer’s rows are unknown, not zero. The other three may well hold copies of them, but nobody can tell from here, so the answer counts as incomplete. Even **4 of 4** can miss the newest pages. A peer alone counts all its own sites.

An empty peer can receive pages as soon as it joins. Once it reports its first tables, it takes part. While it copies segments and builds their tables, ready holders answer first. When other computers take over a site’s tables, the old ones keep theirs and go on answering until all the new ones can. If the answering peers disagree about which computers index the sites, the answer warns you. Try again after their boards agree.

**Some pages could not be checked for newer versions, so some results may show an older version of a page.** On a site with several segments, a search looks for newer versions of the best 1,000 matches. If more pages match, search for less common words to have every match checked. You can also see this when new pages arrive during the search. Then ask again.

**Some computers that keep this site didn’t answer, so some pages may be missing.** Your peer could read one segment but could not confirm whether the site has more. This can happen when two root archivers fail to answer, or when a new root archiver has nothing yet and a displaced archiver fails to answer. The answer counts as incomplete, though it may have everything. In a network of laptops that keeps more than three copies you will see this often, because two of them are usually off.

**Some computers are still moving data, so some pages may be missing.** Computers are copying pages or tables, or passing them on to others, for example after a new computer joined. You usually get all the rows, but OWC can’t promise it until the move is over. A question about everything shows this while any computer asked is moving data. A question about one site shows it only if the computers that keep that site are. Ask again later for a complete answer.

**1 computer is still handing over its pages, so some may be missing.** You can see this even when everyone answered. A computer being removed may hold the only copy of a page. It is no longer asked or counted in the replies. Until it reports that it has handed over its last site, answers about the collection are incomplete, even for one named site. `owc sql --require-complete` then returns an error after printing the answer.

The peer you ask reads its own captures only when the ranking names it. If the board names no holder, a question about the collection fails, even if the peer has a local copy. `SHOW TABLES` and `DESCRIBE captures` still work locally.

### Save a view

```sh
owc view save product_prices \
  "SELECT p.site, p.url, p.observed_at, j.raw AS price FROM json j JOIN pages p USING (capture_id) WHERE j.path = '[\"offers\",\"price\"]'" \
  --description "Latest product prices extracted from JSON." \
  --column price="Raw JSON price value"
owc view list
owc view show product_prices
owc sql "SELECT site, count(*) FROM views.product_prices WHERE site = 'example.com' GROUP BY site"
owc view delete product_prices --cascade
```

Saved [views](glossary.md) appear under the `views.*` schema on this peer and store no extra rows. `owc view save` refuses to overwrite an existing view unless you pass `--replace`. Use `--dry-run` with `owc view save` to validate SQL, check dependent views and inspect inferred columns without saving, `--file` to read SQL from a file and `--description-file` for longer Markdown documentation. `owc view show` and `owc view delete` accept either `<name>` or `views.<name>`. Deleting a view refuses if another view depends on it unless you pass `--cascade`.

In the desktop app, open **Views** (Ctrl+8 or Cmd+8, or from the left sidebar) to read and delete views and add notes to their columns. Write and change them in **SQL**, where you can run them first: use **Save as view** for a new one, or **Edit** on the **Views** screen to open one there. The toolbar shows which view you are editing. Opening other SQL ends that, so saving can’t replace the view by accident. The **SQL** sidebar lists your views under the tables.

Your peer stores views locally in `peer/views.json` (up to 256 views or 512 KiB total; deleting a view removes it and frees its slot). Other peers cannot list or read your views. See [saved views](schema.md#saved-views) in the SQL reference for validation and query rules.

## Ask with an AI harness

If you have Claude Code (`claude`), Codex (`codex`), Antigravity (`agy`) or Pi (`pi`) installed and signed in, you can investigate your connected peer in a desktop **Research**’s **Agent** view, or attach OWC to your own MCP client over stdio with `owc mcp`.

In the desktop app, switch to **Agent** in the top bar (Ctrl+3 or Cmd+3), or click **Ask Agent** from a **Browse** page or an inspected row in **Rows** to switch to the research’s **Agent** view with that page or row attached as context. To discuss an open page, SQL or one of your saved views, choose **Context**, or type `@` in the message and pick it from the list. Picking a view with `@` also leaves its name in your message.

- **Corpus-first and adaptive:** the agent checks what the network already holds with `sql`, sees this peer’s saved `views.*` names, column metadata and descriptions in its instructions and `owc://schema` (documentation and columns, not raw SQL), surfaces coverage and gaps, and turns broad questions into concrete data checks before proposing new crawls.
- **Answers from captures only:** the agent is told to answer from rows it queried or facts you gave it, never with an estimate from the model’s own knowledge. If the captures cannot answer, it says so and asks to crawl public pages that would. These are instructions to the model, so check important figures against the rows.
- **Explicit approval for mutations:** any `crawl`, `save_view` or `delete_view` call pauses for your approval or decline decision in the chat before requesting a crawl or modifying a saved view. A [crawl request](glossary.md#crawling) can ask for up to 20 crawls. You see how many pages and hosts it covers, then approve or decline all of them together. If one cannot start, the card says why and the others carry on.
- **SQL-piped visuals and outputs island:** `visualize` renders inline charts, offline country maps and clickable evidence tables directly from live SQL against the connected peer, with **Refresh**, **SQL ↗**, **Browse ↗**, coverage warnings and a top-right floating outputs island listing the research’s crawls, visuals and SQL queries. The agent picks one of five [charts](glossary.md), a map or a table, and the app draws it: **bars** compare named things, a **count over time** shows how many in each period, a **value over time** shows how a number such as a price changed, a **grid** compares two categories, or one category over time, and **dots** compare two numbers. Bars and counts are drawn in tiles, with a line saying what each tile is worth. A gap in a value over time means nothing was captured there. Hover for exact values and choose **Expand** to see more rows. If the rows cannot be drawn, you see them as a table.

The eye icon turns **Resume when done** on or off. By default, the Agent resumes once, when collection has ended and all captures are ready to query for every crawl it is waiting for. It gets all the results together, and leaves out any crawl it has already seen in `status` as ended with every capture ready. Your own queued messages do not wait for crawls. If indexing makes no progress for 30 seconds after a crawl’s collection ends, the Agent stops waiting for that crawl and gets its ready count with a warning that results may be incomplete. It knows whether that count is **last known**, even when no indexer answers. To wait again after a stall, turn **Resume when done** back on.

If the finished crawl leaves a full list between checks, the Agent resumes with any counts it last saw marked **last known**. If the peer had to set aside a damaged crawl list, the Agent resumes with **Status lost** and any last known counts. The crawl may still be running. If the peer is unreachable, the Agent keeps trying. If the Agent is busy when the last crawl ends, it resumes as soon as its turn ends, even if the turn fails or you cancel it. Closing the session cancels the wait.

The wait continues if you switch screens or research, minimise or hide the app, or close the window to the menu bar on macOS or the system tray on Windows. If you turn off **Resume when done**, checks stop when you leave the Agent screen unless another screen or client is asking.
- **This computer’s peer:** the desktop app routes the session’s MCP tools through the peer on this computer, and closes the session cleanly if you close the research.

Each desktop **Agent** session detects your installed harness (Claude Code, Codex, Antigravity or Pi; pick one in the desktop harness menu, which remembers your last choice across restarts, or set `OWC_AI_AGENT`). The same menu lists the models and reasoning levels that harness offers you. You can change them in the middle of a chat, from your next message on, and OWC remembers your last choice for each harness. **Default** leaves it to the harness. If a model you chose is gone, the chat uses the default and says so. **Fix SQL** always uses the default. OWC connects directly to `claude` (over `stream-json` stdio), `codex` (over `codex app-server`), `agy` (over ACP) and `pi` (over `pi --mode rpc`), with no extra bridge download. Only Pi needs Node.js. Without an `agy` of your own, it uses the copy of Antigravity that T3 Code installs. You may need to sign in to Antigravity again, because T3 Code keeps its own sign-in. Every session runs in an empty private working folder and attaches OWC’s local MCP server with the [SQL reference](schema.md).

- **What leaves your computer:** your question, this peer’s saved view names, column metadata and descriptions (sent at session start and via `owc://schema`, without raw SQL), the SQL queries, and the rows returned by `sql`, `visualize` (summary and up to 5 sample rows) and `status` are sent to your AI harness’s model provider. Within your OWC network, answering peers receive the query conditions and operations (with private `views.*` names stripped)—see [what others learn](#what-others-learn). Your conversation stays local to your computer.
- **Explicit approval in desktop:** the desktop **Agent** view asks for explicit approval per `crawl`, `save_view` or `delete_view` request. Only collect public pages you have permission to crawl; OWC does not check `robots.txt`.
- **Tool boundaries:** for Claude Code, OWC disables built-in shell and file tools (`--tools ""`), runs with `--permission-mode default` and `--setting-sources ""` so existing user allow rules cannot skip OWC’s approval prompts, isolates MCP to OWC (`--strict-mcp-config`), passes session instructions via a private file (`--append-system-prompt-file`), and handles tool approvals over stdio (`--permission-prompt-tool stdio`). For Codex, OWC starts `codex app-server` with `--disable apps --disable connectors --disable plugins --disable shell_tool`, disables web search and any user-configured non-OWC MCP servers for the thread, sets an ephemeral `read-only` sandbox with `untrusted` approval policy, forces explicit `prompt` approval mode on `crawl`, `save_view` and `delete_view`, and declines shell, file-edit and foreign-server approval requests. For Pi, OWC turns off its built-in tools, extensions, skills, context files, project settings and saved chats, and adds one extension of its own that asks OWC before every tool call. MCP servers in your own Pi settings still start, but the AI can’t use them. Other harnesses (including Antigravity or custom commands passed via `OWC_AI_AGENT`) are trusted local programs and may retain their own tools, though OWC still gates `crawl` and view mutations behind explicit approval.
- **Provider independence:** OWC does not read or store your provider credentials; your installed harness handles sign-in and billing under your provider’s own terms.

From the terminal, attach OWC directly to an existing MCP client (such as Claude Code, Codex, Zed or Claude Desktop) by configuring it to run `owc mcp` (or `owc --data /path/to/folder mcp --read-only`):

```sh
claude mcp add owc -- owc mcp
```

```json
{
  "mcpServers": {
    "owc": {
      "command": "owc",
      "args": ["mcp"]
    }
  }
}
```

It serves `sql`, `status`, `visualize` and (unless restricted) `crawl`, `save_view` and `delete_view` over standard input and output, plus the `owc://schema` resource (including active `views.*` documentation and columns, not raw SQL). Pass `--read-only` to disable `crawl`, `save_view` and `delete_view`, `--no-crawl` to disable only `crawl`, or `--no-views` to disable only `save_view` and `delete_view`. Pass `--socket <path>` to connect directly to a peer control Unix socket or Windows named pipe (`\\.\pipe\...`).

The MCP `status` tool shows the connected peer’s [crawl list](#find-a-saved-crawl). Pass the key returned by `crawl` to check a single crawl. For a complete result, wait for `finished` or `limit_reached`, equal counts and both `last_known` and `ready_last_known` set to false.

### Fix SQL

When SQL fails in the desktop **SQL** view, click **Fix SQL** beside the error. Your AI harness reads the SQL and its error, tries a correction and shows the change under the editor. If you ran a selection, only that part changes. To say what you want, write it as a comment in the SQL, such as `-- count by host`.

- **Nothing changes until you click Apply.** Your draft stays under **Recent**. If you edit the SQL before applying a fix, you can only copy it. Run edited SQL again to get a new fix.
- **Not checked** means that exact SQL did not run without an error while the harness worked. A row count means it did. For a large result, such as `5+ rows`, only the first rows were tried. That does not prove it answers your question, so read the change.
- **Read-only.** The harness is asked to use only `sql`, and cannot use OWC to request a crawl or change a saved view. Each SQL fix is a new session, which closes when it finishes or you cancel it.

The harness’s model provider receives the SQL, its error, this peer’s saved view names and descriptions, and rows returned while it checks the fix. The [tool boundaries](#ask-with-an-ai-harness) are the same as for **Agent**. The limit is 4 KiB of SQL.

### Make a view from a highlight

Highlight one thing in **Browse → Content**, such as a book’s title and price. A tooltip offers two choices.

- **Make into a view** gives you a [view](schema.md#saved-views) of everything like it. Your AI harness gets the page, the HTML around your highlight and a few saved pages with a similar layout. It works out what one record is and checks it on other pages of the site. This can take a minute. The view then opens under the page, with your highlight first, and says how many rows are on this page and how many on others. It shows the first 25 of each. Drag its top edge to make it taller. On a page about one thing, such as a single product, you get one row for each page of that kind.
- **Ask** attaches the highlight to this research’s **Agent** chat.

Your harness also writes a short note on what each column holds. Hover over a column’s name to read it. Keep the name your harness suggests or type your own, and click **Save** to keep the view and its notes on this computer. The button then becomes **Open in SQL**. New saved pages appear in it by themselves.

If you already have a view of these things, you get that one instead of a second copy.

- **To change it,** choose **Continue in chat**. Your highlight and the view go to this research’s **Agent** chat, where you can say what you want. The Agent asks before it saves a view.
- **The harness cannot save.** It can only read. **Cancel**, closing the view or leaving the page stops it.
- **When there is no view.** Plain text files, and computers without an available AI harness, offer only **Ask** (which opens **Agent**, where you can set up a harness). If the page could not be parsed, the panel says so. If the harness fails, finds no rows on this page or declines—for example on ordinary paragraphs—the panel explains why and offers **Try again** and **Continue in chat**.

Highlighting alone sends nothing anywhere. **Make into a view** sends the highlighted values, the HTML around them, the page’s address and title, the addresses of the similar pages, this peer’s saved view names and descriptions, and the rows it reads to your harness’s model provider, and its SQL to the peers that answer it, like any other query. The [tool boundaries](#ask-with-an-ai-harness) are the same as for **Agent**, and it uses the harness’s default model.

## Read headings while a crawl runs

While a crawl runs, save this as `headings.sql`:

```sql
SELECT c.capture_id, c.url, c.observed_at, d.text
FROM captures c JOIN dom d USING (capture_id)
WHERE c.site = 'example.com' AND d.name = 'h2';
```

Run `owc sql --file headings.sql` as often as you like. You can query ready rows before any of the crawl’s archive chunks seal. A capture is filed under the site of its own address. If a crawl follows a redirect to another site and keeps the target, use the target’s site to find it. [Check the coverage](#ask-from-any-peer) before interpreting the result. The same heading can appear twice on a page or in separate captures. Check `documents.parse_error` if a document has no headings. If SQL reports an error, discard the answer and check the [query limits](schema.md#query-limits).

A capture’s parsed rows become visible together. You don’t need to wait for another page or for a chunk to seal. The peer writes a compressed Arrow stream for each table that has rows in that part of the index. Each stream seals independently at 32 MiB or 15 minutes, whichever comes first. The age runs from that stream’s first write, even across restarts and splits. It isn’t tied to the archive chunk’s clock. The peer seals idle streams too. If the clock moves back before the first write, the peer seals that stream rather than extending its lifetime.

Once sealed, a stream converts to Parquet when it reaches 32 MiB, 1,024 rows for `dom`, or 16 rows or 64 KiB for the other tables. Smaller sealed streams stay in Arrow. When eight small sealed streams accumulate for one table, the peer combines the four smallest files.

At 256 MiB of Arrow and Parquet across the six parsed tables, the peer aims to split that part into two of about 128 MiB each. It keeps nearby addresses together, splitting a long history by observation time and then capture ID only when necessary. A single capture stays intact even if it exceeds the target.

Leave room for the replacement files alongside the old ones until earlier queries finish. A split writes Arrow before converting large tables back to Parquet. Allow several times the size of the part in free space: in one Wikipedia replay the DOM table was about 3.5 times as large in Arrow as in Parquet. This ratio depends on the pages. While the peer splits a part, new captures wait for their tables. Running queries keep their original view through appends, conversion and splitting.

After an interrupted write, the peer discards only the unpublished tail and retries from the saved capture. If a failure holds up new captures, SQL reports an error rather than silently omitting them. This can affect even a count of `captures`. If the disk fills, free space and restart the peer to retry. Converting and splitting don’t fetch or parse pages again or change the original evidence.

### If the text index is damaged

A peer checks each file of the [text index](glossary.md) before the first search that uses it, and again if the file changes. `owc doctor` checks them all. If the index is damaged, the peer deletes it and builds it again from the saved inputs. You don’t need to do anything. Searches fail or go to another indexer until the new one is open. Then the coverage shows how many captures it has reached.

### Recover a damaged parsed index

If the error names a missing or damaged parsed file, run `owc doctor` while the peer is running. If it names damaged captures, SQLite files or sealed chunks that no other archiver could replace, keep the data folder as it is and check your backup. Don’t try to repair the archive by moving index files.

If the doctor reports no other problem and only the parsed index is damaged, stop the peer and back up the whole data folder. Then move **both** the affected version folder and its matching manifest outside the data folder while the peer is stopped. For example, for `peer/index/parsed/-example.com/-/v2/0/2-links.arrows`, move `peer/index/parsed/-example.com/-/v2` and `peer/parts/-example.com/-/parsed-v2`. Leave the offsets, checkpoints and original responses in place. Restart the peer. It rebuilds those tables from saved captures without fetching the pages again. As during a crawl, only rows already built are visible. Keep the backup until you have checked the results.

## Invite another computer

**Check permission to share before inviting or joining.** Peers can fetch public pages for other members. Archivers share captures automatically. Indexers receive the same bytes to build tables. Files can include request and response headers (including cookies), URLs, bodies and failed attempts. Members can keep copies even after you stop sharing. Your computer may also hold other members’ files.

**You can change the network’s name until another computer joins.** People you invite will see it. Change it in **Invite someone**, or with `owc network invite --name 'Nordic news'`. An older invitation still works but carries the old name. After that the name is fixed, because every peer has its own copy, even if the others are offline or removed. OWC suggests a name such as “Alice’s network” from the first word of your full name on this computer, or from your account name. Accept it, edit it or fill in the field if there’s no suggestion. The same choice appears in **Invite someone** and **Add a computer…**, from solo mode or while this is the only peer.

Both `owc network create` and `owc join` show the network, what will happen to your fleet and this computer’s recommended [contribution](glossary.md) in cores and GiB before you confirm. Use the menu to choose **Start peer**, **Edit contribution**, **Restore recommendations** (after editing) or **Cancel**. When editing, enter CPU in cores and memory or storage in GiB (decimal values such as `0.5` or `3.3` work, as do explicit units such as `512 MiB`). Enter any amount up to the maximum shown. For CPU and memory, entering the recommendation goes back to the default half; for storage, setup always saves the agreed amount in `contribution.json` (rounded to whole GiB when at least 1 GiB). Press Return to keep an amount or `c` to cancel the edit. Save changes to return to the review. The amounts apply from the first announcement.

For unattended use, explicitly confirm with `--yes`. For example, `owc network create --name 'Nordic news' --yes --cpu-millicores 500` or `owc join --stdin --yes --memory-bytes 2147483648 --disk-bytes 10737418240 < desktop.invitation`. These skip review. With `owc network create --yes` and no `--name`, the network stays unnamed. Use only invitations you’ve checked. Don’t put invitation text or keys in commands, logs or shell history.

Each peer belongs to one [fleet](glossary.md) in one network. For example, your laptop and VPS share your fleet. Alice has her own fleet in the same network. OWC checks the keys, not who owns the computers. To take part in another network, your computers [move there together](#move-to-another-network).

**Save your fleet secret somewhere safe.** Run `owc fleet backup my-fleet.key` and move the file to private storage away from this computer. It won’t overwrite an existing file. Anyone with the secret can act as your fleet. OWC cannot recover it for you. A fleet secret alone is neither a network invitation nor a backup of your collection. Backups and fleet invitations need local access to the peer’s files. They do not send the fleet secret through the control socket.

### Add my computer

In the desktop app, open the menu at the bottom right and choose **Add a computer…**. Type an address such as `alice@my-server`, pick a computer from your SSH settings, or paste a whole `ssh -p 2201 alice@my-server` command. In a terminal, run `owc fleet add user@computer`, or `ssh://user@computer:2201` for another port.

It works with a Linux computer (x86-64 or ARM64) with glibc 2.35 or newer, as in Ubuntu 22.04 or Debian 12, that you can sign in to over SSH. **Only add a computer you trust:** it receives your fleet secret.

1. The first time, the app shows the computer’s SSH key and asks you to trust it, then asks for a password if one is needed. It uses the password once, to add your SSH key there with `ssh-copy-id`. If you have no SSH key, it makes one. In a terminal, set up key login yourself first.
2. OWC looks at the computer without changing anything. It installs or updates OWC there only after you choose **Add**.
3. If this starts a new network, choose its name before you confirm. If you join the other computer’s network, it keeps its name.

**The computer that is alone moves.** A new laptop that adds your server joins the server’s network, not the other way round. If both already share a network with others, OWC asks which one to keep; in a terminal, use `--keep mine` or `--keep theirs`. Pages your computers fetched [come along](#move-to-another-network). A computer that is already in the same network as someone else’s must have its peer deleted first.

To add a Mac or Windows PC, or a computer without SSH, run `owc fleet invite desktop.invitation`, transfer the file privately, and accept it on the other computer—open the file in the desktop app (**Join a network** or **Join another network…**), run `owc join` and paste its contents at the hidden prompt, or in a Unix shell or Windows `cmd.exe` run `owc join --stdin < desktop.invitation`—then delete both copies. (On macOS and Linux you can also add a Linux server over SSH directly from the app; SSH setup is not available from Windows.) The file contains **your fleet secret**. Never publish it.

If the connection drops, add the computer again to finish.

### Invite another person

Run `owc network invite` and send the output to Alice. This reusable network invitation **never includes your fleet secret**. It contains the network secret, the name if set, the inviting peer’s ID and contact details, which can include IP addresses, and the peer IDs of up to three other [contacts](glossary.md). It gives no IP addresses for those. Check who sent it. A signature detects damage but doesn’t make the invitation private or tell you whom to trust.

You can share a network invitation privately or publish it as-is on a static website. Anyone with a copy can join and invite others. Taking it down doesn’t revoke copies. Publishing it doesn’t make untrusted participation safe. **Never publish a fleet invitation or backup.**

With a matching build, Alice runs `owc join`, pastes the complete invitation at the hidden prompt and presses Return. A valid invitation prints `✓ Invitation read` without echoing what was pasted. For a file she can use `owc join --stdin < news.invitation` and still review in the terminal. Either way, she should see **Nordic news** and a new fleet before she confirms. She should save her own fleet secret. A network ID or a damaged invitation is rejected before a peer is created. Ask for another invitation and try again.

You can close your computer once you’ve sent the invitation. Verification and setup don’t need a connection to the inviter. The [ranking](glossary.md) picks the other contacts, the most reliable first, and Alice’s peer tries all of them and yours at once. One that answers is enough. Every invitation has its own ranking, so two invitations can name different contacts. It doesn’t expire. It works for as long as one of its contacts is still in the network and can be reached.

Setup waits up to 15 seconds for a neighbour. **None of the contacts in your invitation has answered yet** means setup succeeded, but all of them are off or can’t be reached. The peer keeps trying and connects by itself when one is back. `owc status` and **Network** in the app say so until then. If all of the contacts have since been removed from the network, they say that Alice needs a new invitation. Alice can wait, or [add contacts from a newer invitation](#add-contacts-from-a-newer-invitation).

A new peer finds the other contacts’ addresses from their IDs through n0’s lookup service. With `OWC_DIRECT_ONLY=1` it can’t, so it can only start from the inviter.

### Add contacts from a newer invitation

Any member can make an invitation, but a peer that knows it was removed can’t. If your peer is already in that network, run `owc join` and paste it, or choose **Paste an invitation** on **Network** in the app. OWC asks first, then adds its contacts to the ones your peer has and restarts the peer. For unattended use, add `--yes`. The peer keeps its ID, fleet, pages and saved views. If it has all the contacts already, OWC says so and leaves it running.

A peer saves up to 16 contacts, as many as four invitations can name, with the newest address of each. When the list is full, the oldest go. While it is alone, it tries all of them about once a minute.

A fleet invitation works too if it is from your own fleet. If you had stopped the peer, this starts it, unless you add `--no-start`.

An invitation to another network [moves your computers there](#move-to-another-network) instead.

### Reconnect after a restart

Start the peer with its usual data folder. If `owc peer stop` says the store is still closing, wait before restarting it. Even the peer that created the network can reconnect without a new invitation. Check `owc status` for neighbours and fresh contributions. One reachable contact is enough to get back in touch. While isolated, Iroh Gossip retries at increasing intervals, eventually about once a minute. A peer that still has neighbours also looks for peers it has stopped hearing from. Each time it renews its [report](glossary.md), it asks up to four known peers whose reports are overdue or off the board, and connects to the first that answers. In this release that can take up to about 18 hours. Without internet discovery it can reach only peers whose address it has learned since it started. To learn them, a peer asks each new neighbour for the addresses of peers that neighbour knows. A peer left with no neighbours relies on Iroh Gossip’s retries or on another peer finding it.

Each peer privately keeps up to four recent neighbours’ IDs and direct or relay addresses for this network in `peer/iroh-contacts.json`. It favours neighbours that are still connected and refreshes their addresses about once a minute. A joining peer also keeps the contacts of its invitation in `peer/network.json`. When a peer learns of a removal, it drops that peer ID from its recent neighbours and skips it even if it was a contact. These are hints about where to connect, not contributions or permission to work. Addresses can go out of date.

Without internet discovery, at least one side needs a working route to the other. Each peer tries to reuse its original UDP ports. If a port is busy, it starts on an available port and logs a warning in `peer/run/peer.log`. Free the original port and restart that peer to try it again.

If no known route works, wait for a former neighbour or a contact to come back, or [add contacts from a newer invitation](#add-contacts-from-a-newer-invitation).

### Recognise, remove or recover peers

`owc status` summarises known peers and lists your fleet and neighbours with 12-character short IDs. For each neighbour it says whether the [connection](#see-how-peers-connect) is **direct** or **relayed** now, or **not known yet**. Use `owc status --full` to list every verified peer and fleet ID in full, including known offline peers. In `owc status --json`, `peer.fleetId` identifies this peer’s fleet, `peer.fleetIds` maps known peer IDs to fleet IDs and `peer.removed` lists removed peer IDs while running. This isn’t a live count or a complete list of the network. Once a peer knows 1,024 bindings for peers that haven’t been removed, it stops adding other fleets’ bindings from neighbours alone. Direct connections, its own fleet and removals are still checked and recorded. Peers save each batch of new bindings and removals before acknowledging it. A peer checks the fleet signature for its network and the peer ID authenticated by Iroh. Peers also sign their own fleet bindings so others can check them offline. Neither an SSH connection nor a display name proves fleet membership.

**Remove a computer.** Choose it in the menu at the bottom right, then **Remove…**. In a terminal, run `owc fleet remove <peer-id> --over user@computer` on another of your computers.

The same handover runs when you delete this computer’s peer with `owc peer delete` or replace it with `--replace`. The program and browser stay installed.

- OWC starts a stopped peer first. While handing over pages, it offers no storage. The [ranking](glossary.md) chooses the computers to keep each site. They can belong to someone else’s fleet.
- OWC waits for at least one confirmed copy elsewhere of every part of each site. Just before deleting the peer, OWC checks again. A computer that is itself leaving cannot count as a copy. Each computer OWC counts must send a [storage proof](glossary.md), so saying that it has the pages isn’t enough. When deletion finishes, OWC tells you which sites have only one confirmed copy left. The holders make the missing copies as they normally do.
- When deletion goes ahead, OWC tells the network to remove the peer, even if all the other computers belong to other fleets. When they learn of the removal, the handover warning ends. If OWC cannot confirm that the news reached another computer, it says so. The warning can then last until the report expires, up to three days.
- If a minute passes without progress, nothing is deleted. OWC tells you how many sites have no confirmed copy elsewhere and how many have only one. It lists up to 20 names in each group and says how many more there are. Choose **Wait**, **Cancel** or **Delete anyway**. You can also stop the command or close the app window while it copies pages. The peer keeps its pages and offers storage again with your previous limits.
- If the connection breaks during the handover, try again. If deletion stops after OWC has marked the peer for deletion, the peer stays stopped and its files stay in place. Run `owc peer delete` to review what it holds and confirm once, or choose **Finish deleting** in the app. This deletes the marked peer without starting it. `--yes` confirms the deletion. If you were replacing the peer, you may need to run setup again.
- To keep a restored folder, remove only the `deleting` file at the path OWC shows, then run `owc peer start` or choose **Check again** in the app. Keep a backup. Other peers may already have recorded the removal of this peer ID.
- In solo mode or a network of one, OWC shows where the only copies are. If it cannot start the peer, it also shows where to find the files. Back them up before you decide. If the other computer cannot start its peer, OWC can still delete it over SSH with your explicit agreement after checking its identity. If OWC cannot read the peer key, check the files and delete the peer on that computer. **Delete anyway** or `--discard` can destroy the only copy. For a new deletion, `--yes` alone never skips the handover. Without a terminal, run the command again to retry.
- **Deleting this computer’s peer also deletes its crawl list and saved views.** Other peers can keep the pages, but they do not keep these local records for you.
- If the whole computer is off, it leaves your computers now. The app shows **Resets when it’s back**. When it answers again, it rejoins just long enough to hand its pages over, and is then reset. Keep the app open on a computer that can reach it.
- Without `--over`, `owc fleet remove` removes only the peer ID. The files on that computer stay.

Peers store signed removals and pass them on to neighbours, including on reconnect. When another peer refuses a removed peer ID, it returns the fleet’s signed removal. The removed computer checks that signature against its own fleet ID, network ID and peer ID, saves the removal, stops reconnecting and locks with **Removed from the network** (ignoring any unsigned or mismatched claim). From there, `owc join` (or **Join again** in the app) with a fleet or network invitation to the same network creates a new peer ID and delivers all valid local captures from that network back through the ranking with their original capture IDs and fleet attribution; joining a different network or running `owc network create --solo` (or **Start afresh** in the app) moves the pages your fleet fetched and your saved views with a new peer ID instead. `owc peer delete` warns before deleting captures stored on a removed computer. You can’t remove a peer of another fleet. **Anyone still holding your fleet secret can create a new peer and act as your fleet**, so a stolen computer keeps its pages and that secret.

If both computers are unavailable, ask Alice for a fresh **network invitation**. Use `owc join --fleet-secret my-fleet.key` and paste the invitation at the hidden prompt. The saved secret must belong to that network. Check for your original fleet ID and a new peer ID. Recovery neither removes other peers nor reverses removals. It doesn’t restore lost data.

### See how peers connect

A relayed connection is usually slower than a direct one. If copying is slow, look for **relayed**:

- **`owc status`** shows each of this peer’s neighbours as it is now. In `owc status --json`, `peer.connections` maps peer IDs to `direct` or `relayed`. A neighbour that isn’t listed there is not known yet.
- **`owc board`** and **Network → Peers** show one word for each peer, which describes its last seven days. **Direct** and **relayed** mean nearly always, **mixed** anything between.

A peer notes once an hour how it reaches its neighbours: directly if it reaches at least 90% of them that way, relayed if 10% or fewer, and mixed otherwise. Once a day it works out the average of the last seven days. It needs 24 such hours before it can say, so for the first day or so the connection is not known yet: **—** in the terminal and `null` in JSON. After that the word changes only when the week was clearly different, and it survives a restart. If a week has fewer than 24 such hours, the connection is not known again. A change goes out with the next regular report, which can take six hours.

This describes how a peer reaches its own neighbours, not how it reaches you. It doesn’t say why a peer is relayed.

The [ranking](#read-the-board) gives a peer with direct connections a little more data and work than an equal peer that is relayed, up to a quarter more. A relayed peer still gets both. How much of the time a computer is on counts for more.

### See how much of the time a peer is on

`owc status` shows this peer’s [uptime](glossary.md) on one line, for example `Uptime: 98% over 7 days, 91% over 30 days, recorded since 2026-12-25`. The date is in UTC. If the record is shorter than 7 or 30 days, the share covers the time since it began.

- The peer is on while it runs and has internet. Asleep, switched off or without internet is off.
- A restart for an update counts as on if it takes up to two minutes. So does the time a peer is locked for a wrong clock or a missing browser.
- To tell whether it has internet, the peer looks for a connection to its relay or to a neighbour. With `OWC_DIRECT_ONLY=1` it can only look for a neighbour, so a peer alone there counts as off.
- **Not known yet** means the peer has not checked the time since it started. It is recording already, and shows its uptime again within about a minute of checking the clock.

In `owc status --json`, `peer.uptime` gives `last7Days` and `last30Days`, each with `share`, `onSeconds` and `offSeconds`. `sinceSeconds` is when the record began. `peer.uptime` is `null` while the uptime is not known.

The peer keeps the record in `peer/uptime.json` and saves it every five minutes and when it stops cleanly. It holds when the computer was on and off over the last 30 days, to the minute, and how it [reached its neighbours](#see-how-peers-connect) in each hour of the last seven. After a crash, the time since the last save counts as off. If the file cannot be read, for example because of its permissions, the peer leaves it alone, records nothing and says so in `owc status`. Restart the peer once the file is readable. Nobody else sees the record. It begins when the peer creates or joins its network, or when you first upgrade to a version that has it. Moving to another network starts a new one. Solo mode keeps none.

Once a day the peer works out its **reliability step** from the record, and puts it in its next regular report. Others see the step but not the hours.

| Step | What it takes |
|---:|---|
| 3 | On at least 95% of the time, and for about 160 hours in the last 7 days |
| 2 | At least 55%, and about 92 hours |
| 1 | At least 25%, and 42 hours. A new peer starts here |
| 0 | Less |

The share counts over the last 7 days and over the last 30, and the lower one decides. A peer drops from step 3, 2 or 1 when it is on for less than 85, 45 or 15%, and only if at least five of the last 30 days were that poor. A weekend away changes nothing. If the peer can’t read its record or check its clock for a day, it leaves the step out, and others treat it as a new peer. The ranking puts data on the higher steps first, so a computer that stays on keeps more of it.

### What others learn

Iroh authenticates the peer ID, tries direct connections and can use relays. Even a peer on its own may contact n0’s address discovery and relay services. To skip these services, set `OWC_DIRECT_ONLY=1` in the environment every time you start a peer, including when creating or joining a network. Peers must then be able to reach each other directly. This doesn’t restrict crawls.

Connecting can reveal network addresses to peers and services. Members can pass on your signed [peer report](glossary.md), including your fleet, contribution, IP country when known, software version, whether your peer mostly connects directly or through a relay, and whether its data folder is on a slow disk. Your report says whether you keep any original captures and whether you have any tables. Others can see when either changes. It gives your [reliability step](#see-how-much-of-the-time-a-peer-is-on), which says roughly how much of the time the computer is on, though not at which hours. It gives your peer’s estimate of how much the whole network holds, which says nothing about you. It also holds a **sketch**, 256 bytes that show roughly how much original data your peer keeps. The sketch names no site, but someone who suspects that your peer keeps a certain site can use it to test the guess. Others also learn which jobs your peer is not ready for. They can see when it is copying data, building tables or offering too little memory to fetch one page. These fields give no site names or page counts. Others can also see when your public address is known to belong to a [data centre](#data-centre-addresses). That can show that you use a rented server, or a VPN that runs in a data centre, and roughly when that changes. Your report says nothing about homes, and a missing answer only means not known. It never contains your address or the name or number of its network. Each [no-answer note](glossary.md) gives the short ID and renewal number of a peer that gave yours no answer. Your report includes as many notes as fit. It also says when your computer has handed over its last site while leaving.

Anyone who has an invitation learns the peer IDs of its [contacts](glossary.md): the inviter and up to three of the network’s most reliable peers. That suggests these computers are often on. If the invitation is public, so are the IDs. It gives an IP address for the inviter only, but someone who joins with it can learn the others’ addresses by connecting to them, like any member.

A dispatcher sees the pattern, starting address and limit. A fetcher learns the address it fetches. Holders can read the signed captures, including the fetcher’s identity.

**Questions can reveal what you’re investigating.** The peer you ask sees the full SQL and answer. Each holder it tries for a named site learns that site’s name. A holder doing work sees the assigned parts, columns, aliases, operations and conditions it executes, including literal URLs or search terms. It can infer the question and see matching rows.

A holder checks network membership, capacity and its assignment. It accepts limited read-only operations over those tables, not SQL text, file paths or instructions to contact a third peer. The peers use authenticated Iroh connections, not a public SQL server.

To investigate an expensive query, look under `peer.sql` in `owc status --json` on this computer. Compare the totals before and after asking. They group calls by who did the work, pattern, optimiser version, outcome and `limiting_resource`, such as `transfer` or `memory`. In version 2, `operations` counts the work assigned, including for cancelled queries. For example, `holder_like` means a holder was asked to test a pattern. `coordinator_join` means the requesting peer had a join to finish. A cancelled operation may not have produced any rows.

The totals include jobs, elapsed time, peak engine memory reservations, bytes spilled to temporary storage and SQL bytes sent and received, excluding transport overhead. A holder counts rows towards the requester; the requester counts answer rows. These bounded totals stay in memory until restart. They don’t include SQL, literals, plans, results, error messages or peer identities. They’re available through the private control socket, not shared automatically. If reporting a problem, share just the relevant totals, not the whole status report.

Both peers check network membership and signed fleet bindings over an OWC request connection before allowing a new Gossip connection. [Approval](glossary.md) lasts at most five seconds and works only for that connection. The request connection can close while idle without interrupting Gossip. Use matching builds on all peers: older builds that check membership on the Gossip connection cannot join these peers.

Neighbours compare peer and fleet IDs and removal status when they connect or reconnect. They exchange missing signed fleet updates in batches of up to 32, at most four batches a second. They pass on changes, giving removals priority. If a batch is interrupted, the sender checks what’s still missing and retries without waiting for another change. Repeated failures increase the wait to at most a minute. A new change cuts that wait short. Once caught up, peers send no periodic fleet updates. Removals accumulate, so the disk space and traffic needed to catch up grow with the removal list. Invite only people you trust: a member can create and remove many peer IDs.

The neighbours in `owc status` are this peer’s Gossip neighbours, not everyone in the network. Each neighbour’s contribution comes from its current signed report on the board. Until a report is available, the neighbour still appears but its contribution is `null` in JSON.

### Change your contribution

OWC offers half of this computer by default: half of its CPU, half of its free memory and half of its free space. You can offer less, or up to everything it has. CPU and memory update as resources change; storage is saved at setup in `peer/contribution.json` (by default half of available space, rounded to whole GiB when at least 1 GiB) so the same total storage offered appears in `owc status`, `owc board`, **Network** and the ranking without shrinking as OWC stores data. Check `peer.contribution` in `owc status --json` for the current CPU (1,000 millicores per core), memory and storage. Memory accounts for reported cgroup limits and the process address space limit where available. Under a cgroup limit, file cache can reduce the estimate even when the system could reclaim it. A missing reading is `null`, not zero. Inbound speed is unknown. Outbound speed starts unknown and uses actual file uploads lasting at least one second. The first sets the estimate; each later sample contributes a quarter. This measures recent transfers, not unused bandwidth.

Use **Edit contribution**, or save amounts like these in `peer/contribution.json` inside the data folder:

```json
{
  "cpu_millicores": 500,
  "memory_bytes": 1073741824,
  "disk_bytes": 67108864
}
```

A saved amount replaces the default half. It applies to your own requests too. **Edit contribution** and the command-line options refuse more than the computer has and tell you the maximum. Offering everything can slow down other programs or fill the disk. OWC always leaves the last 256 MiB of the disk free, so that it can finish the files it has started. OWC never offers more CPU or memory than is available at the moment, so `owc status` can show less than you saved.

`cpu_millicores` sets how many pages the peer fetches at once and how much work the ranking gives it. It isn’t a cap: building tables can use every core.

`disk_bytes` is the total storage offered, including data already stored: open and sealed chunks, tables, dispatch snapshots and saved SQL inputs count against it when admitting writes. A write must also fit in the free space on the data filesystem, apart from the 256 MiB OWC leaves. Tables and saved SQL inputs are measured at startup and about once a minute, and a peer finishes building tables for captures it has already accepted, so stored bytes can pass the limit slightly. Leave room for bookkeeping and temporary files. Omit `cpu_millicores` or `memory_bytes` to offer half of what is available at the moment; if `disk_bytes` is omitted, the peer measures `(available + stored_bytes) / 2` once at startup as a stable baseline. Each amount must be greater than zero. This also applies to `--cpu-millicores`, `--memory-bytes`, `--disk-bytes` and **Edit contribution**.

When less than about 256 MiB of the disk is free, the peer stops storing new pages and keeps answering questions about the pages it has. `owc status` then shows **Disk: full**, and `peer.diskFull` is `true` in `owc status --json`. A crawl can stop with `not enough storage space`. Free some space, then start it again. If another program uses up the rest as well, the peer puts off finishing its files, but it may still stop until there is space. The pages it has saved are kept.

If an interrupted removal in an older build left storage at zero, OWC restores the recommended storage on startup and keeps the other limits. Set any previous custom storage limit again.

The peer won’t start if it can’t measure enough CPU, memory or storage to offer a share of each. If `contribution.json` exists but is unreadable or invalid, the peer tells you what’s wrong and refuses to start. A running peer stops when it detects the problem. To avoid a half-written file, use **Edit contribution** or replace the file in one go. Correct the settings, run `owc peer start` and check `owc board`.

### Optional IP country

OWC includes [DB-IP Country Lite](https://db-ip.com/db/download/ip-to-country-lite) in the peer, both on its own and with the desktop app. There’s nothing to install separately. The release build refreshes the database; running peers don’t download updates. [IP Geolocation by DB-IP](https://db-ip.com/), [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/).

OWC checks Iroh’s public direct addresses when they change, not the relay’s address. It sends no lookup request to a geolocation service. Without a usable database or agreeing results, `ip_country` is `null`. A code such as `FI` is a hint, not a person’s location or proof of where a particular page was fetched. When the hint is available, the fetching peer signs it with the capture and names `dbip-country-lite` as its source. SQL shows the code as [`captures.fetch_country`](schema.md#captures).

### Data-centre addresses

Some sites block data centres, so OWC fetches from them last. The peer looks up its public direct addresses in a table that comes with OWC. No lookup leaves your computer. If every one is known to belong to a data centre, the peer says so in its report, and pages go to other peers first. It still fetches a page when the others are full, have too little memory or don’t answer. In a network where every peer is in a data centre, nothing changes. This affects only fetching, not who keeps data, dispatches crawls or answers questions.

**The answer is yes or not known.** The table misses many data centres. A home, a company, a mobile connection, an address reached only through a relay and IPv4 and IPv6 that disagree all count as not known. After the answer stops being yes, a running peer waits ten minutes before it says so, so a changing address doesn’t cause a stream of reports. Each start works the answer out again.

The table is made from a dated [OpenASN](https://github.com/openasn/openasn) release. `owc notices` prints the [credits and licences](../crates/owc/data-centres/NOTICES.md), which are part of the program. Running peers don’t download updates. A new OWC release can bring a newer table, which `make data-centres RELEASE=v2026.12.20` makes from the OpenASN release you name. See [Contributing](../CONTRIBUTING.md#choose-checks).

### Slow disks

Answering a question takes many small reads. They are much slower on a hard disk than on an SSD, so the ranking gives a peer with a slow disk fewer tables and more of the archive. That applies between peers that are on equally much. An always-on computer with a hard disk still comes before a laptop with an SSD. In a small network where several computers hold everything, the ones with fast disks answer most of the questions.

The peer finds out by itself. Once it holds about 1 GiB of data that is more than a day old, it reads small pieces of its own files for a few seconds. Until then its disk counts as fast. It does this again every month, and when the folder has moved to another disk. If a test gives another answer than before, the peer tests again on the following days and changes its report only when three days agree. On another disk the first test counts. A busy computer therefore doesn’t become slow by accident. There is nothing to set. If the test fails, the log says so and the disk counts as fast. The result is in `peer/disk-level.json`. Others see only whether the disk is slow.

### The browser and a complete peer

Each OWC release comes with one headless browser, `chrome-headless-shell` from [Chrome for Testing](https://googlechromelabs.github.io/chrome-for-testing/). `headless-install.sh`, `desktop-install.sh`, the desktop app, **Add my computer** and **Update OWC** install it with OWC, and `owc browser install` does the same by hand. It does nothing if the browser is already there. The browser goes into `browser/<version>` in the data folder. On Linux it brings the libraries and fonts it needs, about 310 MB unpacked, and needs glibc 2.35 or newer. Installing needs about 500 MB free, because the download and the unpacked browser are both on disk for a moment. An upgrade installs the new browser. Once the peer is complete, it removes the browsers of older releases that no running peer uses, and leaves the rest of the folder alone.

OWC launches `chrome-headless-shell` with its OS sandbox enabled by default and routes all network traffic through a local loopback proxy that enforces public-only addresses, respects your system proxy settings and OS certificate store, and enforces transfer caps. If Linux (for example Ubuntu 24.04) or a container blocks the browser sandbox, `owc status` explains this and the peer retries up to every 15 seconds while waiting. You can opt in with `owc browser allow-without-sandbox`, which updates a running peer immediately through its control socket (or writes to the local browser folder when no peer is running, like `owc browser install`). OWC still tries the sandbox first and falls back only when the OS blocks it; reverse this with `owc browser require-sandbox`, which also updates a running peer immediately and shuts down any warm browser so the sandbox is required straight away.

When fetching HTML, OWC skips the browser for pages with no executable code. When a page can run JavaScript, the fetcher compares the plain HTTP response with the rendered page in `chrome-headless-shell`. If plain HTTP already contains the visible content, OWC keeps the HTTP capture (`fetch_method = 'http'`, `fetch_browser` empty) and the site’s dispatcher records that result in its [method cache](glossary.md#crawling) per [URL layout](glossary.md#crawling) so similar pages skip the browser (with periodic [canary](glossary.md#crawling) checks). Plain HTTP is not enough while it shows a [placeholder](glossary.md#crawling) such as “Loading…” that the rendered page replaces with content, and a page showing one is always rendered. After a page has loaded, OWC reads it once it stops changing. It waits up to 15 seconds more while the page’s own scripts or data are still arriving, and less if the page was slow to load. If rendering adds content, OWC archives the rendered HTML (`fetch_method = 'browser'`, `fetch_browser` set to the browser version) and follows rendered links. OWC never logs in, pays for access or bypasses bot challenges: if a page that has not been proven HTTP-sufficient fails to render or returns a challenge or [empty shell](glossary.md#crawling), OWC archives the capture flagged (`blocked`, `empty_shell` or `network_error`) and excludes it from `pages`, rather than falling back to the unverified plain HTTP body. If a page passes the [transfer limit](glossary.md#crawling), OWC stops loading it, keeps what the page showed by then and flags the capture `transfer_limit`. The fetcher’s `fetch` log entry then gives `loaded_bytes` and `largest_downloads`: the size in bytes and address, without its query, of up to five downloads. The size of a download that was cut short is an estimate.

A peer needs to offer 768 MiB of memory for each page it fetches at the same time. It offers half the memory available on the computer, or the [amount you chose](#change-your-contribution) if that much is available. With the default half, about 1.5 GiB must be available for one fetch. A demanding page can use more. The browser limits memory for drawing to 64 MiB. The number of pages a peer can fetch at once also depends on the CPU it offers. If the peer is short of memory or already fetching as many pages as it can, the dispatcher tries the next fetcher in the ranking.

When a peer starts, its browser opens `https://www.wikipedia.org/`. It checks the browser version, the HTTPS certificate and whether the page renders. It compares the computer’s clock with the page’s `Date` plus its `Age` in seconds for a cached copy. If a check fails, the time is missing or the clock looks wrong, it can also try `https://captive.apple.com/` and `https://detectportal.firefox.com/success.txt`. The sites it visits see your address at startup and whenever it checks again.

If a page puts the clock more than five minutes out, OWC tries another host. A page showing the clock is right clears the check. If two hosts agree the clock is wrong, or only one gives a time and it says the clock is wrong, the peer locks with **Wrong clock** and tells you to **Set the right time or time zone.** (for example, noting that this computer’s clock is 26 hours ahead). A clock far enough out can make the certificates look invalid; OWC locks with **Wrong clock** then too. If a page renders at startup but OWC cannot establish the time, the peer can work and `owc status` says **This computer's clock could not be checked.**

The peer locks while it checks again if the clock jumps by more than five seconds or drifts by more than a minute since the last successful check. Waking from sleep alone does not lock the peer. If it can’t check the time after a jump, it stays locked and tries again within a minute. It also locks with **No internet** if the internet drops while OWC is running for about a minute, so a brief Wi-Fi drop does not interrupt your work; once the internet returns, it unlocks by itself.

Whenever a peer cannot be used, the desktop app shows one locked page over your workspace (keeping unsaved SQL and open researches intact underneath) with one plain reason and one thing to do, plus quiet links to **Logs** and **Settings**. `owc sql`, `owc query`, `owc crawl`, `owc status` and MCP give the same plain reason and advice, while raw browser error codes go only to `owc logs`:

| Reason | What to do |
| --- | --- |
| **No internet** | Connect. It unlocks by itself. |
| **Browser sandbox blocked** | Allow running without sandbox (`owc browser allow-without-sandbox`). |
| **Wrong clock** | Set the right time or time zone. |
| **Removed from the network** | Join again or start afresh (`owc join` or `owc network create --solo`). |
| **Browser missing or broken** | Install it again (`owc browser install`). |

While locked, the peer keeps holding captures and answering other peers. It cannot dispatch, fetch, start a crawl or run your SQL or searches (including on pages saved on the same computer). Before the first check finishes at startup, the desktop app shows a quiet starting screen; if the peer is already running and ready, it opens straight into the workspace. A crawl, SQL query or search requested at startup waits up to 30 seconds for the first check. `owc board` answers straight away.

If the browser fails to start and its files no longer match what was installed, the peer downloads it again once, and keeps the old copy until the new one is in place. If the files match, a new download would not help, so the peer locks with **Browser missing or broken** and records why the browser did not start in `owc logs`. If a peer stops abruptly during a check, its browser keeps running until the next check stops it. It needs no restart.

`owc status` shows `Complete: yes` and the page that rendered, or `Complete: no` and the lock reason and advice. In `owc status --json`, look at `peer.complete` and `peer.lock`. The MCP `status` tool gives the same information under `network`. `owc logs` records each attempt and any raw browser error details.

A complete peer can still be short of memory. Check **Fetching** in `owc status` or choose **This computer** in the desktop app. For example, **waiting for memory (768 MiB needed, 512 MiB offered)** means this computer can start a crawl but needs more memory to fetch a page itself. Another peer can fetch it. Free memory on this computer or raise its [memory amount](#change-your-contribution) if it’s too low.

Each status check measures the memory the peer can offer now. Its last report on the board can show a different amount. In `owc status --json`, `peer.fetchMemory` gives `neededBytes`, `availableBytes` and `enough`. It is `null` when the reading is unavailable.

## Use the desktop app

On first launch, the desktop app starts this computer’s peer in [solo mode](glossary.md) so you can browse, crawl, run SQL, save views and use agents straight away. After that it opens straight into your workspace. Quitting leaves the peer running. On macOS and Windows, closing the window leaves the app in the menu bar or system tray (use **Quit** from the tray or **File → Quit** on Windows to exit; reopening the app brings the window back).

**Your computers** are in the menu at the bottom right. Any of them can answer the same questions, so there is nothing to switch between. Choose one to see its state, version, address and stored data, to change how much it may use, read its recent logs, restart, update or [remove](#recognise-remove-or-recover-peers) it. Choose **Add a computer…** to [add another](#add-my-computer).

- **Offline** means it didn’t answer. It may still be running. **Find it** signs in over SSH, starts it if it’s stopped, and adds it again if OWC was set up again there.
- **Moves when it’s back** and **Resets when it’s back** finish by themselves while the app is open.
- **Not added yet** is a computer an older version of the app had saved. Choose it to add it.

**Join a network** in the status bar, or **Join another network…** on **Network**, takes an invitation from someone in that network. Paste, drop or open it. An invitation to the network you’re in only [adds contacts](#add-contacts-from-a-newer-invitation). **Invite someone** on **Network** makes an invitation. While nobody else is in your network, it’s in the status bar too. Choose the network’s name there. In solo mode, copying the invitation creates the network.

If this computer’s peer is missing, stopped, older or newer than the app, the app says so and offers the one step that fixes it.

### Move to another network

A computer is in one network at a time, and your computers move together. The review lists which ones move now and which ones move when they’re back.

- **Pages your computers fetched come along**, with their original times, and so do your saved views. Crawl history stays behind.
- **Pages other people fetched stay in the network you leave.** OWC first checks that another computer there has them. If this computer has the only copy, or no other computer can be reached, it says so, deletes nothing and stays in the old network. You can wait and try again. **Delete anyway** in the app, or `--discard` with `owc join` and `owc fleet add`, moves without them. `--yes` alone never does. If another of your computers refuses to move for this reason, open it in the list of computers to see why and choose.
- **Others in the new network can store and search your pages.**

Each moved capture is signed again for the new network, under an ID that stands for the computer that fetched it. Computers that hold a copy of the same capture sign it identically, so it is stored once. A capture reached through a redirect can be stored twice if the computers hold different parts of the redirect.

The old peer waits in `solo-import/` until every page has been saved in the new network, and is then deleted. The status bar shows the progress. A computer that is still moving can’t move again until it finishes. Until a computer has moved, it stays in the old network. In a terminal, `owc join` moves only the computer you run it on; add the others again with `owc fleet add`.

### Reinstall, change network or uninstall

**Removing the app doesn’t stop the peer or delete its data.** After you reinstall, the older peer may still be running.

- **Keep the peer.** If the app says OWC needs an update, choose **Update it**. It checks that the running peer, network and fleet match this computer’s data folder, stops that peer and starts it again with the app’s version. Its peer ID, fleet and captures stay the same. In a terminal, run `owc peer stop`, then `owc peer start`. `desktop-install.sh` does this for a running peer, even if the old app is gone.
- **Change network.** [Your computers move together](#move-to-another-network).
- **Uninstall or start again.** Choose **This computer** in the menu at the bottom right, then **Delete everything…**, or **Remove…** if you have other computers. Or run `owc peer delete` in a terminal. [Check the handover and what you lose](#recognise-remove-or-recover-peers) before you confirm. Deleting the default peer also removes its boot service. The installed browser stays. To uninstall the desktop app on macOS or Linux and remove its `~/.local/bin/owc` link and boot service, quit the app without setting up this computer again and run `curl -fsSL https://openwebcorpus.org/desktop-install.sh | sh -s -- --uninstall`, which stops any running peer before removing the app. On Windows, uninstall Open Web Corpus from **Settings → Installed apps**; it stops any running peer, removes `owc.exe` from your user `PATH` and removes the login entry while leaving `%LOCALAPPDATA%\owc` intact.

OWC never forces a peer to stop. If a peer doesn’t answer, can’t be verified or is older than v0.1.14, nothing is deleted. Stop it with the version that started it, then try again. If the peer is newer than the app, update the app. `owc status` shows **incompatible** when the running peer uses another control protocol and **unresponsive** when it doesn’t answer.

### Read the board

On a running peer, `owc board` shows an aligned table of the latest signed peer reports it holds, with 12-character short IDs (`*` for this peer, `+` for other peers in your fleet), human units, relative posting times and a summary footer. On a large network in a terminal, add `--all` to show every row or `--full` for full 64-character peer IDs (piped output always includes every row). Use `owc board --json` for the same figures in bytes and posting times in seconds since the Unix epoch. Storage offered is the peer’s persisted `disk_bytes` storage contribution (or `(available + stored_bytes) / 2` measured once at startup if omitted), matching `owc status`. Filling the archive does not change the offer. A write still has to fit both the remaining storage budget (`disk_bytes - stored`) and half of the current free space. The board also reports CPU and memory, whether each peer is complete (`rendersPages`), why an incomplete peer is locked (`lockReason`: `"wrongClock"`, `"noInternet"`, `"sandboxBlocked"`, `"browserBroken"`, `"removedFromNetwork"` or `null`), its [connection](#see-how-peers-connect) and its fleet (`fleetId`, in JSON). OWC uses four separate rankings. It keeps three to six copies per segment for Archive and Index and up to three per site for Dispatch, while allowing any lower-ranked peer to step in when higher-ranked holders do not answer. Fetch ranks peers for each address.

In the **Holds** column, **A** means the peer keeps archive data and **I** means it has index data. A dash means none and **?** means unknown. **D** means the peer still has sites for others, so data is moving. In JSON, `holdsArchive`, `holdsIndex` and `displaced` are `true`, `false` or `null`. **On** is the [reliability step](#see-how-much-of-the-time-a-peer-is-on) from 0 to 3, or **?** if the report has none. Below the table is this peer’s estimate of the size of one copy of everything in the network. In JSON, each peer has `reliabilityStep`, `totalStep` and `totalBytes`, the size that step stands for. They are `null` until the peer has posted them. A peer posts its first total when its board first matches a neighbour’s, and a peer alone posts none. An exclamation mark after the peer ID means the peer does not dispatch or fetch; a line below the table gives the reason, such as `wrong clock`, `no internet`, `cannot render pages` or `reason unknown`. A `#` means it is known to be in a [data centre](#data-centre-addresses). In JSON, `dataCentre` is `true`, or `null` when that is not known. A `~` means its data folder is on a [slow disk](#slow-disks). In JSON, `slowDisk` is `true`, `false` or `null` when it has not been measured. **Connection** shows how it reaches its neighbours. **Age** is the time since the report.

**Not ready for** below the table lists jobs for which the ranking tries other peers first. In JSON, `notReady` lists those jobs, or is empty. A peer copying segments can list Archive and Index. After a transfer it allows thirty seconds for more offers. It also waits for the tables before clearing Index. A peer offering too little memory to fetch one page lists Fetch. None of these changes who keeps the data.

- **Archive** and **Index** fill the most reliable peers first. The ranking [plans](design/ranking.md#the-plan) from the size of everything collected. It fills peers at reliability step 3 to about 80% of their storage, then goes on to step 2 and so on. Peers at the same step share in proportion to their room, and nobody gets more than one full copy. Among them, a peer with direct [connections](#see-how-peers-connect) counts up to a quarter more than a relayed one. An always-on peer that joins gets its share once it has reached that step.
- **Tables need CPU, memory and a fast disk.** Among peers at the same step, those that can read tables faster get more, as far as their disks allow: 128 GiB for each CPU core, up to four cores, or 64 GiB for each GiB of memory, whichever is less. This only divides the tables. It doesn’t limit them, so the only computer that is always on can get all of them.
- **One computer can have more tables than it can read in time.** A question may take two minutes. On 4 cores that is enough to read about 250 GB of tables, for a question that reads every link. We worked that out from a measurement at 71 GB. With more than that, such a question runs out of time. Questions about one site or one address stay fast. Another computer that is always on shares the work.
- **Dispatch** and **Fetch** count CPU limited by memory, at 2 GiB per core, and give direct connections up to a quarter more. Dispatch counts a peer at step 3 twice. Fetch ignores reliability. They use different draws, so the dispatcher need not fetch the page itself. They leave out peers whose report says they don’t render pages, because they aren’t [complete](#the-browser-and-a-complete-peer) yet. Those peers still count for Archive and Index. Fetch puts peers known to be in a data centre after the others, but before peers that have too little memory. Peers with a no-answer note are left out unless no other peer can fetch the page.

The plan and these weights affect the order. They are not a promise of work or a reservation of space. A large disk with little CPU favours Archive. A fast computer with little disk can dispatch and fetch. A balanced computer can build tables and answer SQL. You don’t select jobs.

A peer reporting a different software version still counts in the ranking but is not asked to fetch, keep or answer. Unknown readings are `null`. In this build every member can see the software version too. Keep all peers on the same release so they can share work.

**Last matched a neighbour** (`lastMatchedNeighbourAtSeconds`) is the last time this peer found the same board at a neighbour, or **never** (`null`) since startup. **Caught up with one neighbour** (`caughtUpWithNeighbour`) means the local board still matches that reading, the neighbour is still connected and the board is below its limit. It doesn’t mean everyone agrees. The command reads the local board without contacting anyone.

A peer broadcasts its signed report on starting, on a change to its contribution settings, IP country or [data-centre answer](#data-centre-addresses), when it becomes complete, and on renewal. It posts when it first holds archive or index data, stops holding either or changes which jobs it is ready for. It also posts when making or clearing a no-answer note and when it finishes handing over its sites or holds a site again while leaving. Saving settings through fleet management wakes the peer immediately. Edits to the file can take two seconds to notice. If there’s no neighbour yet, the latest local report waits for the first link.

Neighbours compare short digests on connection and every 30 seconds. On the periodic check, only the peer with the lower peer ID asks, sending its own digest so both sides can note a match. When paired with an earlier build that expects the older digest request, a peer falls back to it, polls from either side, and retries the combined check periodically. They also compare on waking or learning a fleet update. A peer checks again after a burst of changes if it hasn’t matched a current neighbour. Only if the digests differ does either side ask that neighbour for missing reports or higher signed counters, and a peer that made no progress waits before pulling for the same digest again unless the digest or fleet bindings change. Each side fetches up to four batches of 32 per repair and continues straight away if it made progress and there’s more to fetch. It must already know the author’s signed fleet binding and not have a removal for that peer ID. If a report arrives first, learning the binding triggers a fresh comparison. A lost broadcast can wait until the next 30-second check. Gossip can pass on a report even when the receiver won’t keep it.

When this computer’s clock is wrong, `owc board --json` gives the reason in `clockProblem`. The peer uses the time from the check pages to date its reports and archive chunks and judge the age of other reports. At startup the peer loads the saved board and begins posting, renewing and comparing reports even if it cannot reach a check page. It uses the computer’s clock until it can check the time and waits until then to expire reports. It stays on the board and keeps its archive and index. It never uses that time to date captures.

The peer keeps `peer/held.json`, a list of the archive segments it holds and those it let go in the last three days, with their sizes. It works out the sketch in its report from that list. The list itself stays on this computer.

The peer saves its counter before posting. Keep `peer/peer-report-counter.json` with your peer key when restoring a backup. The counter rises even if the clock moves back. If the counter file is missing, the peer can recover the counter from its own signed report on the saved board. Once it has checked the time, the counter is at least the current time in microseconds. A neighbour can also return a newer signed report.

The peer saves its board in `peer/board.json`. At the next 30-second comparison it saves changes to who is on the board, what they hold, which jobs they are ready for and who is handing over pages. A crash can lose changes since the last save. The peer also saves on renewal and when you stop it cleanly. At startup it checks the saved reports again and gets newer ones from its neighbours. It accepts reports dated up to five minutes ahead and counts the time until expiry from the signed posting time. A computer that is off can still count towards the expected replies until its report expires. If the file is damaged, OWC sets it aside and starts with an empty board.

**When a peer gives no answer**, your peer can spend five seconds waiting for a connection. A [no-answer note](glossary.md) in the asking peer’s report puts that peer last among others with the same readiness. The same peers keep the data. A peer that is busy, refuses work or replies with a different version has answered. If the first exchange on a pooled connection times out, the peer counts as silent. Once that exchange finishes, a QUIC acknowledgement or other traffic received while waiting for a reply keeps the connection open for other work and prevents a note. The note stops counting when that peer starts again, clears the note or renews its report on schedule. Posting a note about someone else keeps its renewal number unchanged. A running peer that sees a note about itself posts again straight away the first time. If it receives further notes within an hour, it waits a minute, then twice as long each time, up to its usual renewal interval.

Posting time determines age, not which report wins. Future reports don’t count. Reports stay up for three days. Each peer renews every six hours, staggered by peer ID.

Each peer keeps up to 1,024 reports of at most 2,560 bytes each. At the limit a newer report for an existing author can still replace the old one. A neighbour can displace the oldest report from another peer, but not this peer’s own report or another neighbour’s. Other new authors wait for space. Boards can then stay different and keep requesting repairs.

### See what peers contribute

**Network** opens after setup. It shows what the connected peer has heard in this network, **not who is online**. For example, to check Finland before a crawl:

1. Select Finland on the map or use **Show figures for** with the keyboard. You’ll see how many peers reported and how many people (distinct fleets) they belong to. This doesn’t say they’re ready or that a crawl will fetch from Finland.
2. Switch between **By IP country** and **By continent**, or choose **Unknown** for peers without an [IP country](#optional-ip-country). No reports doesn’t mean there are no peers there. The offline map is drawn in tiles from [Natural Earth](https://www.naturalearthdata.com/about/terms-of-use/) boundaries. More solid tiles mean a larger amount, outlined tiles a reported zero and faint tiles no reading. Small countries get one tile, sometimes slightly out of place. Antarctica and Gibraltar aren’t drawn; use the list instead.
3. Compare totals and the median per reporting peer for each resource. Choose a resource under **Contribution by peer size** to see the number of peers and their share of the total in each range. One tile is 5%, and any share above zero lights at least one. Look for **Connected peer** in the range that includes your peer. Missing readings don’t count towards that resource. A reported zero counts towards the median, but there’s no percentage of a zero total.
4. Choose **Whole network** to clear the filter. **Refresh** rereads the connected peer. None of these actions asks other peers for reports or changes the peer that runs SQL and starts crawls. Manage your computers in the menu at the bottom right.

**OWC usage** measures CPU and memory for the peer process only. It excludes the desktop app and other applications. About once a minute it measures CPU time since the last reading, resident memory and its contribution. It keeps running totals, not individual readings. For each resource the app sums the peers’ averages over the periods they measured with a matching contribution. CPU utilisation is total CPU time divided by total contributed core-time over those observations. Longer periods count for more in that percentage. The current contribution can differ from the period average. A first report can have no usage readings; sleep or a restart can leave a shorter period. Bytes stored count towards the [storage offered](#change-your-contribution) total, which the ranking [plans](#read-the-board) with, rather than a measurement of free space.

### Manage my computers

Open the menu at the bottom right and choose a computer. The connected peer asks it over Iroh, even if the two aren’t neighbours, so this works without SSH. Only your own computers can read these details or change them. This doesn’t grant a shell, file access or access to the control socket.

- A computer is shown by the name in your SSH settings, or by its own hostname. Your fleet can see the hostname; other fleets can’t.
- **Logs** shows up to 20 recent entries, newest first. For this computer it opens **Logs**.
- **Can use** is what the peer makes available now, not current usage or a reservation. The amounts you saved can be higher.
- Choose **Change**, move a slider and **Save changes**. The peer applies the settings without restarting. Each slider shows the recommended half and goes up to everything the computer has, rounded down. Storage is the total offered, including data already stored, up to `available + stored_bytes`: if the peer holds 50 GiB and you set 60 GiB, its storage contribution is 60 GiB and writes stop once stored bytes reach it or the disk is full. Lowering an amount never deletes data. Check the confirmed amounts. Unchanged amounts stay as they were. **Restore recommendations** goes back to half. It clears the CPU and memory amounts and saves a fresh storage recommendation in the draft. **Cancel** discards the draft.

The app asks each of your computers about every 15 seconds. A missed answer triggers two more attempts before it says **Offline**.

**Restart** and **Update** on another computer use SSH. They check the installation and the peer ID first. A running peer stops and starts again; a stopped one is started by **Restart**. This interrupts active crawls and queries, not the computer. OWC won’t force a restart. If a reply is lost, check `owc status` on that computer before trying again.

### Start a crawl

Open **Crawls → New crawl** (Ctrl+N or Command+N). Paste an address into **Start at**, for example `https://books.toscrape.com/catalogue/page-2.html`. The crawl starts at that address, keeping the scheme you entered. **Collect** sets the [pattern](glossary.md#crawling):

| Collect | Pattern |
|---|---|
| Only this page | `books.toscrape.com/catalogue/page-2.html` |
| Pages under `/catalogue/` | `books.toscrape.com/catalogue/*` |
| All of `books.toscrape.com` | `books.toscrape.com/*` |
| All of `toscrape.com`, including subdomains | `*.toscrape.com/*` |

The dialog shows each pattern once. At the root there’s no separate folder choice. For `www.example.org`, the site choice covers `www` too. An IP address has no subdomains.

Choose **Edit** to write a pattern yourself. The desktop checks it as you type, on this computer. It explains mistakes and lets you choose a suggested fix. **Start at** is optional when editing: leave it blank to start where `owc crawl` would without `--from`. Choose **Use choices** to go back.

Set **Capture limit** and choose **Request crawl**. **Requesting…** lasts until the connected peer reports that the dispatcher has saved the crawl. The [crawl list](#find-a-saved-crawl) then opens, even if collection is still in progress. If the peer has stopped, the dialog stays open and says so above **Request crawl**. Start the peer, then request the crawl again. A refused fetch is different: for a private network address, the crawl can be accepted but the fetcher records a `refused` capture without visiting the address.

### Browse saved pages

Each **Research** in the desktop app combines **Browse** (Ctrl+1 or Cmd+1), **SQL** (Ctrl+2 or Cmd+2) and **Agent** (Ctrl+3 or Cmd+3) in one workspace while keeping each view’s state intact as you switch. **Browse** lets you read and follow saved pages directly without writing SQL, **SQL** runs custom queries across the corpus, and **Agent** investigates the corpus with your local [AI harness](#ask-with-an-ai-harness). Move the pointer to the left edge or press Ctrl+\\ or Cmd+\\ to reveal the sidebar (and pin it open if you prefer), right-click a **Research** there to rename it, use Ctrl+T or Cmd+T to start a new **Research**, Ctrl+W or Cmd+W to close the current **Research** (or leave an operational screen), and Ctrl-click or Cmd-click links and actions to open them in a new **Research**. None fetches a website unless you ask or approve a crawl. You can run the same omnibox lookups from the terminal with `owc query`:

```sh
owc query 'https://example.com/terms'
owc query 'site:example.com "privacy notice"'
```

In the desktop app, each **Research**’s **Browse** view starts on the **Start Page** and shows its own omnibox toolbar with **Back** and **Forward** once you navigate (press Ctrl+L or Cmd+L to switch to **Browse** and focus the omnibox, or **Back** to step all the way back to the **Start Page**):

- **Search saved pages.** Type words, quoted phrases or filters such as `site:example.com`, `page:example.com/pricing` or `pattern:*.example.com/docs/*`. Repeating a filter kind matches any of those values; combining different kinds narrows to pages matching all of them. Matching pages appear in a ranked list with title, address, format, capture count, latest observation time and a text snippet, along with coverage above the results. Words must match whole words in the current version of a page. The best matches come first, using the same [`search`](schema.md#search) as SQL. Browse shows up to 50. **Open in SQL** runs the same search there.
- **Open a URL directly.** Paste or enter a web address in the omnibox, or follow a link from a saved page, to open its page view straight away. If the URL has no captures in the network yet, Browse automatically requests a single-page crawl (`limit = 1`) through the normal ranked dispatcher and shows a loading state until the capture is indexed and ready.
- **Timeline.** The left rail lists every capture of the current URL newest first, including failed, flagged and redirected attempts, with dots showing whether the kept document bytes changed compared with the previous capture. The newest unflagged capture is selected by default. Choose **Fetch now** to collect a fresh capture through the site’s dispatcher; Browse adds a loading entry at the top of the timeline and polls until the new capture arrives.
- **Content.** Reads the selected capture offline. HTML and XML pages show all their text in OWC’s own style, with headers, menus, buttons and form fields in place. Where the page’s HTML makes it clear, a main picture sits beside its details, similar items become cards, stories sit beside their pictures and closed menus shrink to a small scrolling box. Stars that OWC draws from a rating in the HTML say so when you point at them. A bar counts the [hidden text](glossary.md#reading-and-desktop) and shows it in place with a dashed outline when you choose **Show**. It also counts components whose text is only in **Rows**. A page opens at its main heading when a lot comes before it; scroll up for the rest. Links open inside Browse. Buttons and fields do nothing, scripts never run and nothing is requested from the site. OWC does not save images, so a frame marks where each one was. One frame stands for a picture the page repeats in other sizes. JSON renders as a collapsible tree, CSV and TSV render as a grid without assuming a header row, and unparsed formats show the kept text. Redirects, flagged captures and parse errors are called out clearly before showing any kept text.
- **Links.** Shows a site link graph centred on the current page, with incoming sites on the left and outgoing sites on the right. Captured sites appear solid and uncaptured outgoing sites appear dashed. Select any site orb to inspect its links and anchor text and click a URL to open it in Browse.
- **Rows.** Displays the indexed `dom`, `json` or `csv` rows for the selected capture in a paginated table (100 rows at a time). On HTML and XML pages that contain embedded JSON scripts, switch between `dom` and embedded `json` from the header bar. When parsing failed, Rows shows `documents.parse_error` and why no parser rows were built. Choose **Open in SQL** to switch to the current **Research**’s **SQL** view (keeping any earlier custom SQL under **Recent**), or **Ask Agent** from the page header or an inspected row to attach that page or element to the current **Research**’s **Agent** view. Hold Ctrl or Cmd while clicking either button to open a new **Research** instead.
- **Highlight.** Highlight something in **Content** to [make a view of everything like it](#make-a-view-from-a-highlight) or ask about it.
- **Page actions (`···`).** Open **Original source** to read or copy the kept document text from `documents`, or **Capture details** to inspect recorded metadata including HTTP status, media type, response time, byte length, SHA-256, flags, parse error, capture ID, fetcher peer and fleet.

Every Browse lookup runs standard read-only OWC SQL through the peer’s normal ranking and surfaces its [coverage and limits](schema.md#coverage-and-remote-work). When indexing is still catching up, a holder did not answer or a computer is still handing over pages, Browse shows a coverage warning rather than treating empty results as proof of absence. On an error, partial rows are discarded and **Try again** retries the lookup.

### Keep OWC up to date

Each release sets the request limit per site, the lifetime of a peer report, the sealing age and the segment size target. Upgrading brings these values to every network.

If you created the network with the defaults in 0.1.29, peers still see each other’s reports during the upgrade. They share work again once their versions match. Existing invitations still work.

Invitations made by earlier releases also work in 0.1.32, with the inviter as their only contact. An invitation made by 0.1.32 that names other contacts doesn’t work in earlier releases, which say it is invalid. Update OWC there first. Existing peers keep the contact they have. Paste a newer invitation to give them more.

If you chose different values, upgrade all peers together. Peers on the old release won’t connect to those on the new one. Ask an upgraded peer for a fresh invitation.

Both the CLI and the desktop app show the installed OWC version (`owc --version`, `owc status`, and the desktop status bar and start screen), along with the **connected peer**’s version when they differ. While the status bar offers an update, point at it to see the installed version.

- **Check for updates:** Run `owc update --check` (or `--json`). The desktop app checks GitHub Releases automatically on launch and caches the result for 6 hours. Set `OWC_NO_UPDATE_CHECK=1` to disable automatic checks and auto-follow.
- **Upgrade one peer:** Run `owc update` on a standalone CLI install or click **Update to X.Y.Z** in the desktop app. OWC downloads the release archive over HTTPS from GitHub Releases, checks `SHA256SUMS.txt` and the staged binary’s `--version`, installs the new release’s browser before replacing any files, stops a running local peer cleanly, swaps the installation atomically with rollback on failure, and restarts. Development builds and package-manager or read-only installs are left untouched with a clear message.
- **Fleet auto-follow:** When one peer in your **fleet** upgrades and posts a newer `software_version` in its **peer report** on the **board**, other active headless peers in **the same fleet** automatically download and verify that release from GitHub Releases, stage its browser while still serving, stagger a brief restart and replace themselves in place. Another desktop app in the same fleet downloads and verifies the release in the background and shows a one-click **Restart to update** button without closing an open window. Peers in other fleets, or removed peers in your own fleet, never trigger an upgrade.

## How holders keep a site

A site starts as one segment. The archive and index use the same segments, with separate rankings for each. The root archivers for `example.com` keep the segment count and pass it down their chain. Dispatch still covers the whole site.

This release aims for **256 MiB of sealed archive bytes per segment**. In our sample that meant about 0.9–1.1 GiB of tables. This is a target, not a disk limit.

When the newest segment reaches the target, the next one begins and new captures go there. Nothing already saved moves, so a page’s earlier versions can be in different segments. A crawl notices a new segment within about 30 seconds, so a segment can pass the target. A computer on its own begins new segments too. A later change of the target leaves existing segments as they are.

The three chains can overlap. On one computer all four jobs run locally. With two peers each chain has two places. With three or more, Dispatch keeps up to three copies and Archive and Index keep three to six. The peers can differ. If a peer cannot take a job or does not answer, the next peer in the full ranking steps in, and hands the data back as the planned holders return. A failure in one job doesn’t change the other rankings.

**How many copies are kept.** OWC keeps three copies of the archive and of the tables if some computer that is nearly always on has room for them. If nobody is, it keeps up to six, so that it is likelier that one of them is on when you ask. You don’t set this. The peers work it out from how often each is on and how much storage it offers.

- The extra copies only use free room. As the data grows, their number goes down before any of the first three copies lacks room.
- When a reliable computer joins, the number goes down again. A computer deletes its extra copy only after all the remaining holders have confirmed theirs with a [storage proof](glossary.md).
- A new network starts with up to six, because OWC doesn’t know yet who is reliable. That takes about a week.
- Extra copies can’t help when everyone is asleep. If you want your sites to be there at night, leave one computer on.

`owc status` and `owc board` don’t show the number of copies. The step under **On** in `owc board` shows how reliable each peer is.

**The second archiver and the second dispatcher come from another fleet.** The best-ranked peer outside the first one’s fleet moves up to second place, so losing one fleet need not lose the captures or the crawl. The others keep their order. With one fleet on the board nothing changes. A small peer in the only other fleet is asked to keep a copy of everything, up to the storage it offers. Indexers can all be in one fleet, because the tables can be rebuilt from the archive. If that fleet is lost, questions wait for that.

**Archive 1 → 2 → 3 and on.** The fetcher tries the archivers in the order the ranking gives, with those that have a no-answer note last. When Archive 1 takes the capture, it replies `Saved` as soon as it has written the capture. It passes the capture to Archive 2 in the background. If Archive 2 fails, Archive 1 tries Archive 3. Each copy counts as durable once the next available archiver has saved it. Until then, switching off the only holder can leave the capture unavailable, and a takeover can lose it. Each pair shares one feed for all the segments they share. A broken transfer resumes from the saved end.

**Index 1 → 2 → 3 and on.** Index 1 follows the open chunk from Archive 1 and passes it down the Index chain. Each indexer builds all the tables, including `dom`. A peer in both chains uses its archive copy. An index-only peer needs temporary space for chunks until it has published the rows, passed the chunks on where required and checked that two current archivers have read the same sealed chunks within the last day and sent a [storage proof](glossary.md) for them, or the only one if there is just one. Each chunk can be confirmed by different archivers. If other archivers are away, the chunks stay until they return or their reports go off the board after three days. The indexer keeps unconfirmed files and tries again. You can still query the published tables. After releasing the chunks, the indexer keeps signed inputs, compressed document text and chunk hashes. After a restart it compares hashes and asks earlier indexers, then archivers, for missing chunks. The ranking puts anyone with a no-answer note at the end of that list.

Archivers compare sealed chunks by hash, one segment at a time, waiting ten seconds between segments. A holder compares with every other holder the ranking says to try now, not just the first that answers. When an archiver returns or the board changes, holders check for missing open and sealed chunks without waiting for another capture or a restart.

When the ranking changes, a [displaced](glossary.md) indexer keeps its tables until every current indexer can answer for the segment. For that time the tables take up space on both. If the peer runs out of space, it drops these tables first, one site at a time, starting with those that others have confirmed. It never deletes archive chunks to make room.

When the ranking changes, a displaced archiver seals its open chunk and keeps the segment until every current archiver has confirmed every sealed chunk by hash and sent a [storage proof](glossary.md) for it. If Iroh has no address for a holder, the peer can ask for [recommendations](#what-others-learn). A recommendation can supply an address, never a different holder. If the connection fails, look for `keeping site until holder confirms` in `owc logs`. The peer logs the warning once. Every ten seconds it queues failed offers again for holders that have finished their previous round and that the ranking names to try now. A no-answer note puts those offers on hold until the note stops counting. A busy holder can delay offers to it while other holders keep receiving their copies. An indexer that does not keep the archive repeats its offers to the next indexer in the same way. A displaced indexer offers any remaining chunks to the current archivers and waits for them all to confirm.

**Dispatch 1 → 2 → 3.** Each dispatcher passes on the saved crawl, its latest checkpoint and any end note in the background. If the next dispatcher does not answer, it tries the next rank. It checks for missing copies when the board changes or a dispatcher reconnects, even for crawls that have ended. These copies live in `peer/dispatch`, not in the chunks. The dispatcher saves the remaining addresses, visited addresses, progress and site pace together. A bigger crawl takes longer to save, so between regular saves it waits ten times as long as the last one took, from 50 milliseconds up to 10 seconds. It doesn’t wait when the crawl ends, when it hands back the work or before it hands a link to another site’s dispatcher.

When the ranking changes, a displaced dispatcher keeps its copy until all current dispatchers confirm they have the same or a later checkpoint. A dispatcher missing the crawl can take a copy from any network member after checking the author’s signature, even if the board has changed again. If it already has the crawl, it can still take a newer checkpoint signed by the same author. It confirms an identical copy without writing it again. If it refuses the handover, the sender tries the next rank.

If a dispatcher stops, the next available dispatcher resumes unfinished crawls from the saved checkpoints without reading captures or SQL tables. Before resuming it checks for a newer checkpoint with every dispatcher without a no-answer note. Stopping the peer, restarting it or a power cut can cause pages since the last checkpoint to be fetched again. Captures already saved are kept. For a small crawl that is well under a second of pages. For a very large crawl or a slow disk it can be a little over 10 seconds, about 1,000 pages at the fastest pace. When a higher-ranked dispatcher returns, the one collecting stops lending, waits for the pages already lent, saves its latest checkpoint and hands it over; if confirmation fails, it resumes. Until then the others leave the crawl to it, even if it is no longer one of the three. If the ranking changes while it saves a checkpoint, it checks its rank again and saves or hands back the same progress. On one computer, restarting the peer resumes its own unfinished crawls from disk. If the only peer on the board has a checkpoint written by another dispatcher, it gives reports up to five seconds to arrive before taking over. A changed ranking triggers a fresh check. A long network split can still lead to repeated requests.

Each open chunk seals at the first of its compressed size target, 15 minutes from the first write, or midnight UTC. A capture in progress finishes first. Later captures and restarts don’t restart the clock. If the peer was stopped, it seals overdue chunks when it starts. The deadline is for sealing, **not** completing a transfer.

Each chunk starts with a target of one minute’s estimated upload, or 64 MiB without a reading. OWC takes the smaller of this estimate and one sixteenth of the free space on the data filesystem, then bounds the result to 1–256 MiB. The `disk_bytes` cap affects whether you can accept a capture, not this sealing target. OWC never splits a capture.

## Protect the evidence

Back up the data folder with the peer stopped. Losing a disk can lose your only copy. Fetching a page again observes a new moment, not the earlier one. Protect the folder: anyone who copies the private key can sign as your peer. The same Iroh key identifies the endpoint and signs captures. If `peer/peer.key` is missing, damaged or doesn’t match the saved identity, startup fails. Restore the original from backup; a new key cannot recreate it. Protect `peer/network.json` (the network secret), `peer/fleet.key` (the fleet secret) and `peer/fleets.sqlite` (signed fleet bindings and removals) too.

A signature identifies the signer. It doesn’t prove the fetch happened as recorded or that the page still says the same thing. Check [coverage, freshness and provenance](schema.md#coverage-freshness-and-provenance) before drawing conclusions.

## Read a saved response offline

On an archiver, look in `peer/archive/YYYY-MM-DD/` for sealed chunks. Work on a copy with the peer stopped.

This build can’t read older per-site WARC, Arrow or Parquet archives. When you create or join a network, the review shows where their WARC files are and offers to delete them.

A complete fetch has linked WARC 1.1 metadata, request and response records, each compressed separately. The response body is what the HTTP client received **before** decoding `Content-Encoding`. This is not a packet recording. OWC represents the exchange as HTTP/1.1, reconstructs the host and status line and leaves out transfer framing already removed by the client. The signed capture includes the client’s headers, including repeated values, and a separate hash of the original body. OWC doesn’t infer the fetching country from the site’s address.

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

The default limit is 24 MiB both before and after gzip decompression. A refused, interrupted or over-limit fetch has metadata but no complete response. A page that passes the [transfer limit](glossary.md#crawling) keeps what it showed by then. Check `captures.flags` in the [SQL reference](schema.md#captures). A complete HTTP error response, such as a 404, can still have a body. OWC keeps text and structured documents only. It records a PDF, image, video or other binary response with the flag `not_text` and without its body. Binary files archived by 0.1.35 or earlier stay in the archive. If you move that archive to another network, their records move but the files don’t.

## Check the collection

After a crash, an error message or restoring a backup, start the peer and run `owc doctor`. The peer checks the saved part of each open archive chunk before it discards an unconfirmed tail. If the saved part is damaged, the peer keeps the whole file and pauses writes for that site. Other sites carry on. If the site paused at start-up, restart the peer after restoring the file.

**A peer reads all its sealed chunks about once a month.** It reads one at a time and rests in between, so crawls and SQL can carry on. A computer that is off for part of the day reads faster while it is on. If a chunk is damaged, the peer asks the site’s other archivers for a good copy, in the order of the ranking, and puts it in the place of the damaged one. You don’t need to do anything. `owc status` then shows a line like this:

```
  Damage:        2 damaged chunks found, 1 repaired, 1 not repaired yet
```

If no archiver has a good copy, the peer keeps the damaged file and asks again every ten minutes. It also asks as soon as an archiver comes back. A peer on its own can only find damage and report it. Until a damaged chunk is repaired, its segment may refuse new pages because the peer can’t tell whether it already has them. The next archiver takes them. If there is no other archiver, the peer begins the next segment.

`owc status` names each known damaged file and the site it belongs to. For example, you might see **Damaged file for example.com** followed by a path ending in `.warc.gz`. The peer keeps a damaged file and leaves it out when offering or counting copies. It can still answer from readable tables and will warn you about [incomplete answers](schema.md#coverage-and-remote-work).

If the damaged file is a crawl checkpoint, the peer can take a good copy from another dispatcher. It keeps the old file with a name ending in `.damaged` and logs that name. The warning clears when the good copy is in place.

If the peer finds a damaged crawl list or list of saved views, it sets the file aside and starts with an empty list. The same goes for a damaged [uptime record](#see-how-much-of-the-time-a-peer-is-on), which starts again from then. The log, `owc status` and `owc doctor` tell you where the file is. A damaged list of held segments starts again with what the peer holds now. Crawls already running carry on. The saved views are in the file set aside. Keep that file and check your backup.

Starting the peer does not check every sealed chunk. The monthly check carries on where it stopped, and the peer reads chunks it already knew were damaged again first. Run `owc doctor` to check everything now.

`owc doctor` asks the running peer to check, without stopping crawls or SQL:

- every signed capture and response body in this peer’s archive chunks, including originals it kept for other peers
- the local SQL inputs
- the BLAKE3 hash of each sealed chunk

It also tries to repair the damaged chunks it finds. For these the next step says that there is nothing to do.

`owc doctor` checks the signed segment counts stored here and checks each local segment according to this peer’s jobs. An archive-only peer can be healthy with sealed chunks and zero SQL segments. An index-only peer can be healthy with SQL segments but no sealed chunks after forwarding. A peer doing both checks both. If it joins the archive ranking before its copies have arrived, the doctor can report missing archive copies. Check again after catch-up. A peer that only dispatches or fetches may have neither files nor tables. The report describes this computer, not the whole network.

The report ends with `healthy` or a list of problems. Each problem names the file or part and the next step. The command exits with a non-zero status if there is a problem. `owc doctor --json` gives the same report as the control socket. Its `captures` field counts signed captures checked in the archives.

If the doctor reports damage it couldn’t repair, keep the data folder as it is, stop the peer and check your backup. Don’t move, truncate or delete files to make the report pass.
