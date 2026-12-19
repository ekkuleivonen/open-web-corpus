# SQL reference

Use `owc sql` or the desktop app for read-only questions. In v0.1.0 these read the selected peer’s tables. In builds from `main` the selected peer [asks the network](running-a-peer.md#ask-from-any-peer). [Try a first query](getting-started.md).

## Coverage and remote work

On [development networks that follow pieces](running-a-peer.md#ask-from-any-peer), `SHOW TABLES`, `DESCRIBE` and other questions that read no collection data run locally. To ask one holder per site, limit every input to named sites, directly or through a join on `capture_id`. Examples include `WHERE c.site IN ('example.org', 'example.com')` and equality on `host` or `url`.

Otherwise the peer asks its whole board. This includes partial site names, questions with unrestricted inputs and subqueries it cannot narrow to named sites. Only the first peer in each site’s ranking among those answering counts that site. Check the peer count and the coverage of archived captures. Neither proves every site was present. `crawls` is unavailable in this experiment. The directory checks below are for `main`.

A network of one uses the local tables. In a shared network, each question about the collection covers local data and the [published views](running-a-peer.md#find-parsed-parts-before-running-sql) found through the directory. An equality on `captures.site` can narrow the lookup. Otherwise the peer may need all eight directory groups. The peer checks the IDs in the [crawl records](#crawls) it finds against the selected versions. An archived capture missing from the index cannot be replaced by another capture. Zero matches still tells you nothing about unpublished captures for which no record was found. A truncated lookup, missing or conflicting evidence, isolation from the network or a missing required holder is an error. SQL reports known indexing gaps alongside the answer. If the records show archived captures but none is ready in the selected views, the query fails.

For example, **Coverage: 1,089 of 1,100 archived captures. 11 awaiting indexing.** means the selected snapshots contain ready rows for 1,089 distinct IDs from those records. It doesn’t count result rows. Joins, other filters, aggregation and `LIMIT` don’t change it. Zero matches don’t rule out matches in the other 11. This isn’t the `indexed` progress counter: one can advance before the other. An input outside those records is shown separately, not counted as an archived capture. If there are no confirmed captures in the records found, the answer says **Published views only**.

Use the same read-only SQL over OWC tables and views whether the captures are here or on another peer. The peer you ask chooses one source for each part and uses the same versions for every scan, including subqueries and joins of a table to itself. It never substitutes just the local rows for an unavailable input.

Holders can select columns, filter, join different tables on `capture_id`, count rows and send candidates for `ORDER BY … LIMIT`. For example, a holder can test `d.text LIKE '%silver lighthouse%'` in a join and send only the matching IDs and URLs. These operations have limits: a literal `LIKE` or `ILIKE` pattern can use up to 4,096 bytes on a holder, and an ordered selection up to 16 column keys and 100,000 candidates.

If a holder can’t do an operation, it streams the necessary columns in batches for DataFusion on the requesting peer to finish the question. That can cost much more than the answer: a more complex text condition can transfer whole documents, even those that don’t match. No archive files are downloaded for SQL. [Check who can see your conditions](running-a-peer.md#what-others-learn).

The requester combines captures across holders for joins on URL, `pages`, `hosts`, windows, distinct counts, ordering, offsets and limits. The latest capture of a URL can be on a different holder from an earlier capture. For predictable ordering, include a tie-breaker such as `capture_id`.

`EXPLAIN` checks coverage and can contact holders to prepare the work. When work is remote, it shows the requesting peer’s plan with assigned inputs, not the plans inside each holder. `EXPLAIN ANALYZE` also runs the question.

## Query limits

Each query has a time limit of two minutes and an answer limit of 80 MiB. In builds from `main`, the query engine budgets half the memory available when you ask, accounting for reported process and cgroup limits. On Linux this can include inactive file cache the peer’s cgroup can reclaim. This is a budget for the engine, not a limit on the whole peer.

Large sorts and joins can write intermediate data to the system temporary folder. The engine budgets one sixteenth of the space available there and removes its temporary files when it finishes. If it can’t measure the space, it works in memory only. Protect that folder as well as the collection: temporary data can contain page content.

In the ranking experiment, the requester checks up to 12 peers at a time and sends one assignment per answering peer, up to the board limit of 1,024 peers. On `main`, a requester makes at most 12 remote availability requests, each for up to 128 views on one holder. Each holder limits active reservations for planning to 12 and releases them when the connection closes or the query time limit expires. A holder admits up to two remote requests at once, splitting the smaller of its engine budgets and the memory and storage it contributes between them. It needs at least 32 MiB of available memory allowance and a non-zero CPU contribution. A distributed question can use up to 32 input streams per holder in one assignment of up to 512 KiB. Repeated scans can need separate streams. For a question combining `crawls` with pages, each holder budgets one eighth of its query memory, up to 64 MiB, for distinct crawl IDs. It allows 128 bytes per ID and sends them in batches of up to 4,096, within the same SQL transfer budget.

The requester and each holder separately limit SQL traffic in both directions combined to half that query’s memory budget or 320 MiB, whichever is less. This counts the assignment and streamed protocol bytes, not [directory replies](running-a-peer.md#find-parsed-parts-before-running-sql) or transport overhead. The requester counts all its holders together. One streamed message must also fit in 16 MiB and in a quarter of the requester’s memory budget divided between the remote holders and their input streams. Holders split wide batches into smaller messages, but a single row must still fit. Holders don’t exchange rows with one another.

If a query runs out of memory, temporary space, transfer allowance or time, try a narrower question. **Discard any partial answer after an error.** For errors building or reading parsed rows, [check the saved data](running-a-peer.md#recover-a-damaged-parsed-index). Zero matches describe only the rows covered by this query.

On a network of one, **indexing pending** warns of missing captures in known crawls, unfinished rows or [sealed archive checks](running-a-peer.md#fill-gaps-from-sealed-archives) on this peer. Damage to the local membership list is an error, not just a backlog. Shared SQL checks coverage against the crawl records without waiting for this peer to finish checking its archive copies.

For Rust clients, `Client::sql` returns `QueryStatus` only after the last batch. Discard earlier batches if the call fails. `Local(Some(true))` signals the local warning, `Local(Some(false))` no known local backlog and `Local(None)` unknown status. `Shared(CaptureCoverage)` gives `ready` and `archived` for the records checked, plus `ready_outside` and `pending_outside` for inputs not in those records. `Summaries` describes a query about `crawls` alone.

For unchanged crawl records and parsed versions, a peer can reuse a coverage check. For changed versions, it compares counts and [capture fingerprints](glossary.md) for confirmed, committed and ready inputs. Each selected source counts once, even when several holders can answer. Matching fingerprints don’t prove that a holder has the pages. The peer still checks the signed versions and reserves the required inputs. If the crawl has advanced by up to 128 captures since the lookup, the record holder can check the newer IDs against the ordered digest and remove just those IDs from its comparison. The query keeps the earlier counts.

For small differences the peer asks for [difference sketches](glossary.md) in stages, up to 72 cells per sketch. It checks the candidate IDs against crawl membership and both sets of inputs. For example, if 1,000 captures are confirmed and 1,000 are ready but three ready IDs are outside the records, coverage is **997 of 1,000**, not 1,000 of 1,000. A committed capture with unfinished rows isn’t ready.

For larger differences or versions without the necessary summaries, the peer can check the IDs in batches of up to 128. Each holder reads the signed capture metadata for a reserved view once for those batches and releases the list with the last reservation. It budgets 96 bytes per input, up to one eighth of its query memory, with a shared ceiling of 64 MiB per peer. Coverage checks have a separate transfer allowance of up to 320 MiB or half the requester’s memory allowance, whichever is less. If the check can’t finish within the limits, the query fails. A `site = 'example.org'` condition can reduce the work.

A question combining `crawls` with pages always fetches and checks the relevant signed summaries. A previous coverage check must match those summaries as well as the selected versions. To detect missing summaries, each holder also reads the crawl IDs from the assigned capture metadata, not the document bodies. This can mean a full metadata scan even for `LIMIT 0`. Each peer can keep up to 8,192 of these IDs across 64 assignments in memory, so an unchanged assignment needn’t repeat the scan. A change to the assignment or a cache miss can make the next question more expensive.

## Reading the tables

Types are written plainly: text, integer, timestamp (always UTC), boolean, map, array.

A column that does not apply to a row is empty, which in SQL is `NULL`. That is not the same as a text with nothing in it: an `<a>` with no text has the `anchor_text` `''`, and a link that is not an `<a>` has none.

## How the corpus tables fit together

```
hosts ──< pages ──1 captures ──1 documents
                         │──< dom
                         │──< links
                         │──< json
                         └──< csv
```

- **`captures` has one row per indexed capture**, failed fetches included. Each has a `capture_id`. In builds from `main` the [index writer](running-a-peer.md#where-to-query-a-capture) can differ from both the fetching peer (`peer`) and the archive peer. A local fetch needn’t appear here. A capture can be queryable before its archive seals. A row does not confirm that the original was saved. [Archive copies](running-a-peer.md#check-for-another-copy) keep the same ID and signature; copying a WARC doesn’t copy SQL tables. A holder can later [fill missing captures](running-a-peer.md#fill-gaps-from-sealed-archives) here or at another writer. A separate [sealed parsed copy](running-a-peer.md#query-a-parsed-copy) supplies the same capture columns and `documents.text` without a local WARC. `peer` still identifies the fetcher, not the holder.
- **`pages` is the present.** It has one row per address, pointing at that address's latest unflagged capture.
- **`documents` holds the whole text of each kept capture**, whatever its format.
- **`dom`, `links`, `json` and `csv` hold what the parsers made of it.** A capture that no parser reads has only its `documents` row. A failed parse also has only that row, with `parse_error` saying why. A successful parse can produce no rows in a particular table without an error.
- All five are keyed by `capture_id` and carry nothing else about the page. They cover kept captures regardless of whether `pages` points at them, so they hold history.
- **Each query pins one version per [parsed source](glossary.md)**, not a single instant shared by all computers. “Latest” means latest in that snapshot. On a network of one, `documents`, `dom`, `links`, `json` and `csv` show a capture together once its rows are built, so for a moment a capture can be in `captures` and not yet in `links`. Appending rows, sealing streams and [splitting the parsed index](running-a-peer.md#read-headings-while-a-crawl-runs) don’t change a running query’s view. In a shared network only the ready part of each selected version appears, even in `captures`. A holder opens files at the boundaries it published. Ready live rows count before sealing. A sealed copy can answer for the same version, never in addition to it or instead of known newer live rows.

A question about the present joins a content table to `pages`, and a question about history joins it to `captures`:

Every second-level heading on one site, in its latest version:

```sql
SELECT p.url, p.observed_at, d.text
FROM dom d
JOIN pages p USING (capture_id)
WHERE p.site = 'example.com' AND d.name = 'h2';
```

The same headings in every version ever captured:

```sql
SELECT c.url, c.observed_at, d.text
FROM dom d
JOIN captures c USING (capture_id)
WHERE c.site = 'example.com' AND d.name = 'h2';
```

## Coverage, freshness and provenance

These examples use illustrative addresses. Run them after crawling data of your own; they do not fetch anything.

Count what has been captured by host. These are counts of the corpus, with no denominator for the real site:

```sql
SELECT host, pages, captures, first_observed_at, last_observed_at
FROM hosts
WHERE site = 'example.com'
ORDER BY host;
```

Compare the selected page with its latest fetch attempt. A recent failed or flagged attempt can leave older content selected:

```sql
SELECT url, observed_at, last_attempt_at, last_attempt_http_status
FROM pages
WHERE site = 'example.com'
ORDER BY observed_at;
```

Find who observed each version, including failed attempts. The peer ID records who signed the observation, not independent proof that it was honest:

```sql
SELECT url, observed_at, fleet_id, peer, crawl, http_status, flags, content_sha256
FROM captures
WHERE url = 'https://example.com/'
ORDER BY observed_at, capture_id;
```

Find repeat captures that returned identical bytes:

```sql
SELECT content_sha256, count(*) AS captures
FROM captures
WHERE url = 'https://example.com/' AND has_body
GROUP BY content_sha256
HAVING count(*) > 1;
```

## Corpus tables

### `crawls`

In builds from `main`, one row per recorded crawl, including crawls with no indexed captures. A [progress query](running-a-peer.md#check-crawl-progress) just about `crawls` reads the local records directly on a network of one. On a shared network it uses the latest signed summaries it can find. It doesn’t need page rows or capture lists. Copies don’t add rows. If the lookup is incomplete, the command warns you or reports an error. `Client::sql` returns `QueryStatus::Summaries(true)` for that warning. `completed` describes confirmed progress, not whether those pages are available now.

[Join `captures` to `crawls` using `crawl`](running-a-peer.md#ask-from-any-peer) to see the status with each capture. On a shared network the rows come from the same verified summaries used to check page coverage. OWC checks the distinct crawl IDs in the selected page inputs before applying your filters or limit. A missing required summary or conflicting evidence stops the query, even if a join would have hidden the problem. This kind of question returns `QueryStatus::Shared` on a shared network.

For recent crawls, use `SELECT crawl, status FROM crawls ORDER BY started_at DESC LIMIT 10`. This limits how many summaries each peer needs to return. Filters and aggregates can require the full history. Directory replies are paged, with up to 64 crawls and 512 KiB per reply. A shared lookup has a budget of up to 40 MiB, reduced when memory is limited. These network limits don’t apply to a local collection of one peer.

If two starters claim the same crawl ID, or a newer report contradicts confirmed progress, OWC leaves out that crawl and reports an incomplete lookup. Other crawls can still be inspected. Don’t treat a count from an incomplete lookup as the total.

| Column | Type | Meaning |
|---|---|---|
| `crawl` | text | Crawl ID, as in `captures.crawl` |
| `fleet_id` | text | Fleet ID of the starter, even if other fleets helped |
| `peer` | text | Peer ID of the starter, not necessarily the fetcher |
| `pattern` | text | The address pattern as understood by OWC |
| `capture_limit` | integer | Maximum number of captures to keep, not a predicted total |
| `status` | text | `crawling`, `archiving`, `indexing`, `completed`, `failed` or `cancelled` |
| `archived` | integer | Distinct accepted captures with confirmed archive writes |
| `indexed` | integer | Those captures with confirmed indexing outcomes, including recorded parse errors |
| `started_at` | timestamp | When the crawl started |
| `updated_at` | timestamp | Last change of state or confirmed progress, not the last time the starter was seen |
| `finished_at` | timestamp | When the crawl completed, failed or was cancelled; otherwise `NULL` |

### `hosts`

One row per host name in the corpus.

| Column | Type | Meaning |
|---|---|---|
| `host` | text | The host name, such as `shop.example.com` |
| `site` | text | The site, normally a registered domain. An IP address or a host consisting entirely of a suffix is its own site |
| `suffix` | text | The registry suffix, ignoring private entries. `NULL` for an IP address |
| `pages` | integer | Its pages: the rows `pages` has for this host |
| `captures` | integer | Every fetch of this host, failed ones included |
| `first_observed_at` | timestamp | The earliest capture |
| `last_observed_at` | timestamp | The newest capture |
| `links_to` | map of text to integer | For each other site this host's pages link to, how many links. `{}`, not empty, when they link to no other site |

`hosts` shows the same captures as every other table, so while a crawl runs it changes as captures arrive.

### `pages`

One row per address with at least one unflagged capture, unless its latest unflagged capture is a redirect. An address that now redirects is not a page, and its captures stay in `captures`. Equal observation times are ordered by `capture_id` ascending when selecting both the page and the latest attempt.

| Column | Type | Meaning |
|---|---|---|
| `url` | text | The address, in its normal form |
| `host` | text | Its host name |
| `site` | text | Its site |
| `capture_id` | text | Its latest unflagged capture |
| `observed_at` | timestamp | When that capture was made |
| `last_attempt_at` | timestamp | When the address was last fetched, whatever came of it |
| `last_attempt_http_status` | integer | The status of that last fetch |

A flagged capture never replaces a page. If the last attempt was flagged, `capture_id` still points at the last unflagged capture, and the two `last_attempt` columns show the last attempt.

### `captures`

One row per fetch. On `main` the [WARC archive](running-a-peer.md#read-a-saved-response-offline) keeps the original body of a complete response. The SQL columns below still describe the document after content decoding. A binary response can be in the archive without a `documents` row. Refused, failed and incomplete captures remain visible here even when there is no response body.

| Column | Type | Meaning |
|---|---|---|
| `capture_id` | text | The capture's id: the SHA-256 of its deterministically encoded record, in hex. The signature is kept separately |
| `url` | text | The address, in its normal form |
| `host` | text | Its host name |
| `site` | text | Its site |
| `path` | text | The path part of the address |
| `query` | text | The query part of the address |
| `requested_url` | text | The address as it was linked or named, before it was put in its normal form |
| `redirect_url` | text | Where this response pointed, if it was a redirect. The crawl fetches that address as a capture of its own. |
| `observed_at` | timestamp | When the fetch was made, by the fetching peer's clock |
| `response_time` | integer | How long the answer took, in milliseconds, from sending the request to the end of the answer, or to where the fetcher stopped reading it, when it was cut off, too slow or too large. Empty when no answer came. |
| `http_status` | integer | The status the server returned |
| `flagged` | boolean | True when it has any flags |
| `flags` | array of text | Why the response was flagged, empty otherwise. From the fetch: `refused`, `network_error`, `document_too_large`, `not_text` or `http_error`. From the flagger, worked out when read: `blocked`, `login_wall`, `paywall` and `empty_shell` |
| `has_body` | boolean | True when text was kept, not a test for an archived HTTP body |
| `media_type` | text | The media type the server declared |
| `format` | text | How it was read: `html`, `xml`, `json`, `csv`, `tsv`, or `unparsed`. Decided from the bytes where they prove it, otherwise from the media type, otherwise from an address that ends in `.csv` or `.tsv` |
| `byte_length` | integer | Size in bytes after undoing gzip, before character decoding. For an unrecognised content coding, OWC checks the received bytes for text as they are. Includes bodies rejected as `not_text` even though `has_body` is false. Null if reading or decompressing the body failed. |
| `content_sha256` | text | SHA-256 of the kept document bytes after decompression, before character decoding. Different gzip streams can have the same document fingerprint. |
| `crawl` | text | The crawl the fetch was part of |
| `fleet_id` | text | Fleet ID of the fetcher, not necessarily the starter or holder |
| `peer` | text | Peer ID of the fetcher that signed the capture |

### `documents`

One row per capture whose text was kept: every capture where `has_body` is true.

| Column | Type | Meaning |
|---|---|---|
| `capture_id` | text | The capture the text came from |
| `text` | text | The whole document, turned into characters; available once its rows have been built |
| `parse_error` | text | Why the document has no rows, when a parser reads its format and made none: `parse_timed_out`, `parse_memory_exceeded`, `parse_crashed` or `document_malformed`. Empty otherwise. Only `document_malformed` is the same on every machine; the others can depend on the machine that parsed it |

The characters come from a fixed rule for each format: a UTF-8 byte order mark if there is one, then the character set the server declared, then the one the document names itself (a `<meta>` in HTML, the declaration in XML), then UTF-8. JSON is always UTF-8. Bytes that do not decode are replaced. The document itself is kept as it came, so the text can be decoded again by a better rule. The parsers start from the same characters, and what they build can differ: where this text has `&amp;`, `dom` has `&`.

Once processing finishes, a kept document is readable even if parsing failed. The other tables may have no rows for that document because the format is unsupported, the document is malformed or parsing hit a limit. Check `parse_error` before interpreting an empty result.

Which media types no parser reads, and how often:

```sql
SELECT media_type, count(*) AS n
FROM captures
WHERE format = 'unparsed'
GROUP BY media_type
ORDER BY n DESC;
```

Documents that have no rows, and why:

```sql
SELECT c.url, c.format, d.parse_error
FROM documents d
JOIN captures c USING (capture_id)
WHERE d.parse_error IS NOT NULL;
```

### `links`

One row per link that a crawl could follow: one that points to an `http` or `https` address with no user name or password in it, found in an HTML or XHTML page, a sitemap or a feed. A link to anything else, such as `mailto:`, has no row here: it is in `dom`, in the element's attributes.

| Column | Type | Meaning |
|---|---|---|
| `capture_id` | text | The capture it was found in |
| `node_index` | integer | The `dom` node that is the link |
| `raw_href` | text | The link before it was resolved: an attribute's value, the address in a `<meta>` refresh, or for a sitemap or an RSS link, the element's text |
| `anchor_text` | text | For an `<a>`: the text inside it, with each run of whitespace made one space, up to 512 characters. Empty for other links. |
| `target_url` | text | The address it points to, resolved and in its normal form. `raw_href` keeps it as it was before that. |
| `target_host` | text | That address's host name |
| `fragment` | text | The part after `#`. Empty when the link has no `#`. |

In builds from `main`, use `site_of(target_host)` to group destinations by [site](glossary.md), even when the exact host has never been fetched. It takes a host name, not a URL. A link alone doesn’t mean OWC has indexed pages on that site.

### `dom`

One row per node of an HTML or XML page, as the parser built its tree. HTML is parsed with the scripting flag on; JavaScript is not executed. The tree is built as a browser with that flag builds it, so the tree has the `<html>`, `<head>` and `<body>` a page left out.

| Column | Type | Meaning |
|---|---|---|
| `capture_id` | text | The capture the node came from |
| `node_index` | integer | Its place in document order, counted from zero |
| `parent_index` | integer | The `node_index` of the node that encloses it |
| `subtree_end_index` | integer | The `node_index` of the last node inside it |
| `sibling_index` | integer | Its place among its siblings |
| `depth` | integer | How deep it is in the tree |
| `kind` | text | `document`, `doctype`, `element`, `text`, `cdata`, `comment`, `processing_instruction` or `document_fragment` |
| `name` | text | For an element: `h1`, `p`, `a`, `td` and so on, without any prefix. For a doctype, its name. For a processing instruction, its target. |
| `namespace` | text | For an element: the namespace it belongs to. Every HTML element has the XHTML namespace. |
| `value` | text | For a `text`, `cdata`, `comment` or `processing_instruction` node: its content, as written |
| `attributes` | map of text to text | For an element: its attributes, in order of their names. Empty for other nodes. |
| `text_direct` | text | The text directly under the node, without what is inside its child elements |
| `text` | text | The text of everything inside it |
| `text_start` | integer | Where the node's `text` begins in the page's text, counted in characters (Unicode code points) from zero |
| `text_end` | integer | Where it ends: the place just after its last character |

The document is node 0, and its `text` is the page's text. Every other node's `text` is the slice of it from `text_start` to `text_end`. Pieces of text that are neighbours under the same parent are joined as they are, and every other join gets exactly one space: `<p>Foo<b>bar</b>baz</p>` reads `Foo bar baz`. The exact pieces are in `value`. What sits in a `<template>` hangs under a `document_fragment` node.

Everything inside a node is the range from its `node_index` to its `subtree_end_index`, so no recursion is needed:

Every link inside the page's `<nav>` elements, for one capture:

```sql
SELECT l.target_url
FROM dom nav
JOIN links l
  ON l.capture_id = nav.capture_id
 AND l.node_index BETWEEN nav.node_index AND nav.subtree_end_index
WHERE nav.capture_id = '…' AND nav.name = 'nav';
```

### `json`

One row per value in a JSON response, and in every `<script>` of a page whose whole text is JSON. Nothing is guessed: no types are inferred beyond what JSON itself says.

| Column | Type | Meaning |
|---|---|---|
| `capture_id` | text | The capture the value came from |
| `node_index` | integer | For JSON inside a page: the `dom` node of the script it came from. Empty for a JSON response. |
| `value_index` | integer | Its place in the capture, in document order, counted through every script of a page |
| `parent_index` | integer | The `value_index` of the object or array that holds it. Empty for a top value. |
| `path` | text | Where it sits, as a JSON array with no spaces, such as `["jobs",null,"title"]`, where `null` stands for any position in an array. The top value's path is `[]`. |
| `array_indices` | array of integer | The actual positions for each `null` in the path, counted from zero. An array with nothing in it when the path has no `null`. |
| `kind` | text | `object`, `array`, `string`, `number`, `boolean` or `null` |
| `raw` | text | The value as written, a string with its quotes. Empty for objects and arrays. |
| `string_value` | text | For a string: its content, unescaped. Empty when the string holds half of a pair of characters, which cannot be written as text. |

Every price a site's pages state about themselves, in every version:

```sql
SELECT c.url, c.observed_at, j.raw
FROM json j
JOIN captures c USING (capture_id)
WHERE c.site = 'example.com' AND j.path = '["offers","price"]';
```

### `csv`

One row per record in a CSV or TSV response. No header row is assumed, no types are inferred and no delimiter is guessed: CSV is split on commas and TSV on tabs.

| Column | Type | Meaning |
|---|---|---|
| `capture_id` | text | The capture the record came from |
| `row_index` | integer | Its place in the file, counted from zero |
| `cells` | array of text | The record's cells |
| `raw` | text | The record as written, without its line ending |
