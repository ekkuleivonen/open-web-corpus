# SQL reference

Use `owc sql` or the desktop app for read-only questions. The selected peer [asks the network](running-a-peer.md#ask-from-any-peer). [Try a first query](getting-started.md).

Every `site` column, including `captures.site`, gives the root site name. Even when a site has [more than one segment](running-a-peer.md#how-holders-keep-a-site), use `example.com` in SQL, never a segment key such as `example.com/1`.

## Coverage and remote work

`SHOW TABLES`, `DESCRIBE` and other questions that read no collection data run locally. To ask one indexer per needed segment, limit every input to named sites, directly or through a join on `capture_id`. Examples include `WHERE c.site IN ('example.org', 'example.com')` and equality on `host` or `url`. A question about a `url` asks every segment of its site, because any of them can have a version of the page. For each needed segment the asker tries one holder at a time in Index ranking order until one answers. Ready peers come first. Peers with a no-answer note come last in each group. A holder with none of the segment’s files cannot answer. A [displaced](glossary.md) indexer that still has the site for others answers first.

For both kinds of question the Index ranking skips peers that report no tables, unless nobody eligible reports tables yet. It keeps peers whose reports lack that field. A question about everything expects a reply from each peer the ranking names. The ranking leaves out peers with a [no-answer note](glossary.md) unless they all have one. Those left out count as unanswered. This applies to partial site names, unrestricted inputs and subqueries it cannot narrow to named sites. Each segment counts once. The first ready indexer taking part counts it. If none is ready, the first indexer taking part counts it. While tables move to other indexers, a [displaced](glossary.md) indexer that still has them reads the segment instead. All use the asker’s list of indexers, weights and readiness.

A stopped peer can still appear on the board until its report expires. Check the peer count and the coverage of archived captures. Neither proves every site was present.

A [leaving peer](glossary.md) is outside the count of expected replies. While it may still hold pages, even a named-site answer is incomplete. `owc sql --json` reports `complete: false` and the number of computers still copying pages in `handingOver`. MCP calls that count `handing_over`.

A named site may have more than one segment. Without a signed count, a question can read one segment but warn that pages may be missing. This happens if at least two current root archivers did not answer, or if one has nothing yet and a displaced archiver asked in its place did not answer. JSON shows `unconfirmedSegments: true`. MCP calls this `unconfirmed_segments`.

On a site with several segments, a [`search`](#search) checks the best 1,000 matches for newer versions of the pages and leaves older ones out. If more pages match, or captures arrive during the search, it still answers, but some results may show an older version of a page. `owc sql --json` then shows `uncheckedVersions: true` and `complete: false`. MCP calls this `unchecked_versions`.

While computers copy pages or tables or pass them on, `owc sql --json` shows `movingData: true` and `complete: false`, even if every row is there. MCP calls this `moving_data`. A question about named sites shows it only if the peers that keep those sites are moving data.

When a question covers the whole collection, all the expected peers may answer but disagree about which peers index the sites or what their Index weights are. Some pages may be missing. In that case `owc sql --json` shows `differentIndexers: true` and `complete: false`. MCP calls the warning `different_indexers`.

If the board names no holder or no holder answers, the question fails. The asking peer reads its own captures only in ranking order, even on a network of one.

**Coverage: 1,089 of 1,100 archived captures. 11 awaiting indexing.** means the answering peers have rows ready for 1,089 of the captures they counted. This is not a count of result rows. Joins, filters, aggregation and `LIMIT` don’t change it. Zero matches don’t rule out matches in the other 11. Each answering peer checks its parsed tables and open-chunk lengths against its local checkpoints, and checks open-chunk records when reading `documents.text`; `owc doctor` verifies every signed capture and body across open and sealed chunks. A capture not yet received by that indexer is missing from both counts. Check [crawl status](running-a-peer.md#find-a-saved-crawl) to see how many of a particular crawl’s captures are ready to query, including redirects and failed attempts.

If a file is damaged, a question about a named site tries the next indexer in the ranking. A question about everything uses the readable tables and warns that some pages may be missing. Check the warning even if every peer answered and every capture has a row. In `owc sql --json`, `complete` is false and `damaged` names an affected site.

For a question that uses [`search`](#search), the first number counts captures that are in both the tables and the [text index](glossary.md). The text index follows the tables, so it can be a little behind while a crawl runs.

Use the same read-only SQL over OWC tables and views whether the captures are here or on another peer.

Holders can select and compute columns, filter (including timestamps, `IN` lists up to 1,024 items, and pure expressions), join tables on `capture_id` (including extra join conditions such as DOM subtree ranges), match [CSS selectors](#pick-elements-with-css), compute partial `GROUP BY` / `DISTINCT` / `COUNT` / `SUM` / `MIN` / `MAX` / `AVG` summaries, narrow `row_number() OVER (PARTITION BY url …) = 1` candidates (used by `pages`), and send candidates for `ORDER BY … LIMIT`. For example, a holder can test `d.text LIKE '%silver lighthouse%'` in a join and send only the matching IDs and URLs. These operations have limits: a literal `LIKE` or `ILIKE` pattern can use up to 4,096 bytes on a holder, an `IN` list up to 1,024 items, and an ordered selection up to 16 sort keys and 100,000 candidates.

If a holder can’t do an operation, it streams the necessary columns in batches for DataFusion on the requesting peer to finish the question. That can cost much more than the answer: a non-pushable condition can transfer whole columns, even for rows that don’t match. No archive chunks are downloaded for SQL. [Check who can see your conditions](running-a-peer.md#what-others-learn).

The requester merges partial aggregates across holders and combines captures for cross-holder joins on URL, `pages`, `hosts`, windows, distinct counts, ordering, offsets and limits. The latest capture of a URL can be in a later segment on a different holder from an earlier capture, so the requester completes the final `pages` selection. For predictable ordering, include a tie-breaker such as `capture_id`.

`EXPLAIN` shows the query plan, not a directory of peers or their holdings. `EXPLAIN ANALYZE` also runs the question.

## Query limits

Each query has a time limit of two minutes and an answer limit of 80 MiB. The query engine budgets half the memory available when you ask, or the [memory you chose to offer](running-a-peer.md#change-your-contribution) if that much is available. It accounts for reported process and cgroup limits. On Linux this can include inactive file cache the peer’s cgroup can reclaim. This is a budget for the engine, not a limit on the whole peer.

Large sorts and joins can write intermediate data to the system temporary folder. The engine budgets one sixteenth of the space available there and removes its temporary files when it finishes. If it can’t measure the space, it works in memory only. Protect that folder as well as the collection: temporary data can contain page content.

The requester checks up to 12 peers at a time and sends one assignment per answering peer, up to the board limit of 1,024 peers. A holder admits up to two remote requests at once, splitting the smaller of its engine budgets and the memory and storage it contributes between them. It needs at least 32 MiB of available memory allowance. Invalid contribution settings stop the peer. A distributed question can use up to 32 input streams per holder in one assignment of up to 512 KiB. Repeated scans can need separate streams.

The requester and each holder separately limit SQL traffic in both directions combined to half that query’s memory budget or 320 MiB, whichever is less. This counts the assignment and streamed protocol bytes, not transport overhead. The requester counts all its holders together. One streamed message must also fit in 16 MiB and in a quarter of the requester’s memory budget divided between the remote holders and their input streams. Holders split wide batches into smaller messages, but a single row must still fit. Holders don’t exchange rows with one another.

If a query runs out of memory, temporary space, transfer allowance or time, try a narrower question. **Discard any partial answer after an error.** For errors building or reading parsed rows, [check the saved data](running-a-peer.md#recover-a-damaged-parsed-index). Zero matches describe only the rows covered by this query.

For Rust clients, `Client::sql` returns `QueryStatus` only after the last batch. Discard earlier batches if the call fails. `Holders` reports the replies expected and received, missing sites, ready and archived captures, how many computers are handing over pages, whether data is moving, whether a segment count is unconfirmed and, for named sites, the answering peer ID by segment key in `holders`. `Local` means the question read no collection data.

## Reading the tables

Types are written plainly: text, integer, number (with decimals), timestamp (always UTC), boolean, map, array.

A column that does not apply to a row is empty, which in SQL is `NULL`. That is not the same as a text with nothing in it: an `<a>` with no text has the `anchor_text` `''`, and a link that is not an `<a>` has none.

## How the corpus tables fit together

```
hosts ──< pages ──1 captures ──1 documents
                         │──< dom
                         │──< links
                         │──< json
                         └──< csv
```

- **`captures` has one row per indexed capture**, failed fetches included. Each has a `capture_id`. The `peer` column names the fetcher, not necessarily the holder. [Indexers](running-a-peer.md#how-holders-keep-a-site) keep the same ID and signature and build all tables, including `dom`. An archiver that does not also index does not serve SQL. Rows can be ready before the archiver seals the chunk.
- **`pages` is the present.** It has one row per address, pointing at that address's latest unflagged capture.
- **`documents` holds the whole text of each kept capture**, whatever its format.
- **`dom`, `links`, `json` and `csv` hold what the parsers made of it.** A capture that no parser reads has only its `documents` row. A failed parse also has only that row, with `parse_error` saying why. A successful parse can produce no rows in a particular table without an error.
- **`search('…')` finds pages by their words** and scores how well each one matches. It covers the same captures as `pages`.
- All five content tables are keyed by `capture_id` and carry nothing else about the page. They cover kept captures regardless of whether `pages` points at them, so they hold history.
- **Each answering peer pins the files for its part of a query.** There is no single observation time shared by all computers. Only ready captures appear, even in `captures`. Appending rows, sealing streams and [splitting the parsed index](running-a-peer.md#read-headings-while-a-crawl-runs) don’t change that read. Ready rows count before sealing.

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
| `fetch_method` | text | How that capture was fetched: `http` or `browser` |
| `fetch_browser` | text | The browser and version that rendered it, such as `HeadlessChrome/159.0.8154.112`. `NULL` for `http` captures. |
| `last_attempt_at` | timestamp | When the address was last fetched, whatever came of it |
| `last_attempt_http_status` | integer | The status of that last fetch |

A flagged capture never replaces a page. If the last attempt was flagged, `capture_id` still points at the last unflagged capture, and the two `last_attempt` columns show the last attempt.

### `search`

`search('…')` finds the pages whose current capture has every word you give it, and ranks them. Put it after `FROM`:

```sql
SELECT url, title, score, snippet
FROM search('"mandatory arbitration" privacy')
WHERE site = 'example.com'
ORDER BY score DESC
LIMIT 20;
```

| Column | Type | Meaning |
|---|---|---|
| `url` | text | The address, in its normal form |
| `host` | text | Its host name |
| `site` | text | Its site |
| `title` | text | The page’s title |
| `format` | text | The format of that capture, as in [`captures`](#captures) |
| `capture_id` | text | Its latest unflagged capture, the same one `pages` points at |
| `observed_at` | timestamp | When that capture was made |
| `score` | number | How well the page matches. Higher is better |
| `snippet` | text | A short piece of the page’s visible text around the words. The start of the text if the words are only in the title or address |

- **Words.** A page matches when its title, visible text or address has all the words. Capitals don’t matter. Text inside double quotes must appear as a phrase, in that order. Without quotes, `low-cost` means the two words `low` and `cost`, anywhere on the page. Scripts, styles and hidden elements are not searched. If a page could not be parsed (see `documents.parse_error`), only its address is searched.
- **Whole words only.** `search('arbitr')` does not find “arbitration”. Use `LIKE` or `ILIKE` on [`documents.text`](#documents) to look for part of a word, for markup or in earlier versions of a page. They compare every character, so they are much slower.
- **Languages written without spaces.** Chinese, Japanese, Thai, Lao, Burmese and Khmer can be searched by any run of characters, down to a single one.
- **Every match, unless you set a limit.** With `ORDER BY score DESC LIMIT 20`, each indexer sends only its best 20 matches. A condition such as `site = 'example.com'` is applied before the best are chosen.
- **Scores.** A word counts for more when few pages have it. Pages that match equally well get very slightly different scores, so they keep the same order each time you ask, apart from a very rare tie between indexers. Compare scores only within one answer.
- **Order.** Add `ORDER BY score DESC` to get the best matches first. As with any table, rows come in no fixed order without it, and a plain `LIMIT` can leave out better matches.
- **Joining.** Name it to join it: `FROM search('refund') s JOIN dom d USING (capture_id)`. While a crawl runs, `pages` can already point at a newer capture than the text index, so join to `captures` for facts about the capture that was found.

### `captures`

One row per fetch. Dispatchers store crawls, checkpoints and end notes separately. They are not WARC records or SQL rows. The [WARC archive](running-a-peer.md#read-a-saved-response-offline) keeps the original body of a complete response. The SQL columns below still describe the document after content decoding. A binary response can be in the archive without a `documents` row. Refused, failed and incomplete captures remain visible here even when there is no response body.

| Column | Type | Meaning |
|---|---|---|
| `capture_id` | text | The capture's id: the SHA-256 of its deterministically encoded record, in hex. The signature is kept separately |
| `url` | text | The address, in its normal form |
| `host` | text | Its host name |
| `site` | text | Its site |
| `path` | text | The path part of the address |
| `query` | text | The query part of the address |
| `requested_url` | text | The address as it was linked or named, before it was put in its normal form |
| `redirect_url` | text | Where this response pointed, if it was a redirect (including a cross-document client-side redirect during a browser fetch, which records `redirect_url` without archiving the destination’s DOM under the starting address). If the crawl follows it, that address is a capture of its own |
| `follows` | text | The `capture_id` of the capture whose redirect or refresh led to this one. Join it to `capture_id` to trace a page back to the address asked for. `NULL` when the address was asked for directly or found as an ordinary link, or when the crawl shared a fetch another crawl had already made |
| `observed_at` | timestamp | Time on the site dispatcher’s clock. If the clock goes back, the dispatcher reuses the newest date for the site unless it is more than five minutes ahead. For a loan, its time at lending plus the fetcher’s elapsed time from receipt to response |
| `response_time` | integer | How long the answer took, in milliseconds, from sending the request to the end of the answer, or to where the fetcher stopped reading it, when it was cut off, too slow or too large. Empty when no answer came. |
| `http_status` | integer | The status the server returned; for `browser` captures, the final document response’s status |
| `flagged` | boolean | True when it has any flags |
| `flags` | array of text | Why the response was flagged, empty otherwise. From the fetch: `refused`, `network_error`, `document_too_large`, `not_text`, `http_error`, and during browser rendering `blocked`, `empty_shell` or `transfer_limit`. `document_too_large` means the document itself is over 24 MiB, and `transfer_limit` that everything the page loaded passed the [transfer limit](glossary.md#crawling). `not_text` means the server declared a binary type, such as PNG or PDF, or the response starts like a PDF or has binary data in its first 1,445 bytes. Its body isn’t kept, except in archives made by 0.1.35 or earlier. From the flagger, recorded when indexed: `blocked`, `login_wall`, `paywall` and `empty_shell` |
| `has_body` | boolean | True when text was kept, not a test for an archived HTTP body |
| `media_type` | text | The media type the server declared |
| `format` | text | How it was read: `html`, `xml`, `json`, `csv`, `tsv`, or `unparsed`. Decided from the bytes where they prove it, otherwise from the media type, otherwise from an address that ends in `.csv` or `.tsv` |
| `byte_length` | integer | Size in bytes after undoing gzip, before character decoding, or for `browser` captures the size of the uncompressed UTF-8 rendered DOM snapshot. For an unrecognised content coding, OWC checks the received bytes for text as they are. `NULL` if reading or decompressing the body failed, or the response is `not_text`. Captures made by 0.1.35 or earlier have a size for `not_text` too. |
| `content_sha256` | text | SHA-256 of the kept document bytes after decompression, before character decoding. Different gzip streams can have the same document fingerprint. |
| `fetch_method` | text | How the page was fetched: `http` or `browser` |
| `fetch_browser` | text | The browser and version that rendered the page, such as `HeadlessChrome/159.0.8154.112`. `NULL` for `http` captures. |
| `fetch_country` | text | [IP country](running-a-peer.md#optional-ip-country) of the fetcher when it made the capture, such as `FI`. It is a hint and says nothing about where the site is. `NULL` when not known, as in solo mode |
| `crawl` | text | Empty for captures made by the dispatcher |
| `fleet_id` | text | Fleet ID of the fetcher, not necessarily the holder |
| `peer` | text | Peer ID of the fetcher that signed the capture |

For `browser` captures (`fetch_method = 'browser'`), the archived body is the uncompressed UTF-8 rendered DOM snapshot rather than the original HTTP bytes, and `response_headers` in the capture record omits wire `Content-Encoding` and `Content-Length` headers, keeping the final document response’s other headers. `http_status` records that final document response’s status, `byte_length` is the UTF-8 byte length of the rendered snapshot, and `fetch_browser` names the browser and version that rendered it (`NULL` for `http` captures).

### `documents`

One row per capture whose text was kept: every capture where `has_body` is true.

| Column | Type | Meaning |
|---|---|---|
| `capture_id` | text | The capture the text came from |
| `text` | text | The whole document turned into characters, or `NULL` if the original cannot be read |
| `parse_error` | text | Why the document has no rows, when a parser reads its format and made none: `parse_limit_exceeded`, `parse_crashed` or `document_malformed`. Empty otherwise. `document_malformed` and `parse_limit_exceeded` are the same on every machine; `parse_crashed` records an unexpected panic inside a parser and can vary across builds |

If an original is damaged after its row has been built, the row keeps its `capture_id` and `parse_error`. In an incomplete answer, `COUNT(*)` still counts this row and `COUNT(text)` leaves it out. A filter such as `WHERE text LIKE '%lighthouse%'` also leaves it out. Use `WHERE text IS NULL` to find these rows.

The characters come from a fixed rule for each format: a UTF-8 byte order mark if there is one, then the character set the server declared, then the one the document names itself (a `<meta>` in HTML, the declaration in XML), then UTF-8. JSON is always UTF-8. Bytes that do not decode are replaced. The document itself is kept as it came, so the text can be decoded again by a better rule. The parsers start from the same characters, and what they build can differ: where this text has `&amp;`, `dom` has `&`.

Parsers stop with `parse_limit_exceeded` when a document exceeds fixed structural bounds: 2,000,000 DOM nodes, DOM nesting depth 512, 64 MiB of DOM text and attribute bytes, 2,048 attributes on one element, 2,000,000 total attributes, 2,500,000 JSON values, JSON nesting depth 512, 96 MiB of JSON path bytes, or 4,000,000 CSV or TSV cells.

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

Use `site_of(target_host)` to group destinations by [site](glossary.md), even when the exact host has never been fetched. It takes a host name, not a URL. A link alone doesn’t mean OWC has indexed pages on that site.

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

### Pick elements with `css`

`css` tests a node against a [CSS selector](glossary.md). It is true or false, so it goes wherever a condition does:

```sql
SELECT p.url, d.text
FROM dom d
JOIN pages p USING (capture_id)
WHERE p.site = 'example.com' AND css('article h2');
```

With more than one `dom` in the question, name the node each selector tests. Every product beside its price, on pages that put both in one `.product`:

```sql
SELECT product.capture_id, name.text AS name, price.text AS price
FROM dom product
JOIN dom name
  ON name.capture_id = product.capture_id
 AND name.node_index BETWEEN product.node_index AND product.subtree_end_index
JOIN dom price
  ON price.capture_id = product.capture_id
 AND price.node_index BETWEEN product.node_index AND product.subtree_end_index
WHERE css(product.node_index, '.product')
  AND css(name.node_index, '.product h3')
  AND css(price.node_index, '.product .price');
```

- It tests the node that the row’s own `capture_id` and `node_index` name, whatever the question did to them, so `SELECT target_url FROM links WHERE css('nav a')` gives the links inside `<nav>`. It is `NULL` when either is, and when no such node exists.
- The short form tests the only `dom` in the question. Beside a `dom`, name a link’s node with `css(l.node_index, …)`. When you name a node, its page comes from the `capture_id` of the same table.
- If the rows no longer show both columns, it tests the `dom` row they came from, as long as there is only one it could be. After a `GROUP BY` that drops them there is none, and the question is an error.
- The selector can be any text, such as a column with one selector for each site, and is worked out once for each row. A `NULL` selector gives `NULL`. An unusable selector written in `css` itself is refused before any indexer is asked. One from a list, a `CASE` or a column is an error only when a row uses it.
- It knows the page as it was saved. Attributes, siblings, `:has()`, `:not()`, `:is()`, `:nth-child()` and `:empty` work. States and generated parts that need a live browser, such as `:hover` and `::before`, are errors, even inside `:not()` or `:is()`, and so are namespace prefixes. In SVG and XML, an attribute with a prefix, such as `xlink:href`, matches `[*|href]`. Names in XML pages keep their case. A selector never matches what sits in a `<template>`.
- For a plain element name, `d.name = 'h2'` is faster: `css` reads every node of the pages it tests, because a match can depend on the nodes around it. Limit the question to the sites or captures you need.
- Selectors written in the question, including a `VALUES` list of up to 64 usable ones, are matched by the indexers. Any other selector is matched on the asking peer. It receives the `dom` rows in question and keeps those pages in memory until the answer is complete, so a question over many pages can pass the memory limit.
- A subquery that returns one value, such as `(SELECT count(*) …)`, can take its selector from a column of the outer question. A selector worked out there in another way can be refused, as `LIKE` is. Join the two instead.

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

## Saved views

This peer can save named, documented plain SQL [views](glossary.md) under the `views` schema, such as `views.product_prices`. A view stores no rows of its own: it expands on the asking peer and runs live over the corpus tables using the same site narrowing, coverage counts and query limits as running the SQL inline.

```sql
SELECT site, count(*)
FROM views.product_prices
WHERE site = 'example.com'
GROUP BY site;
```

- **Discovery:** Saved views appear in `SHOW TABLES`, `DESCRIBE views.<name>`, `information_schema.views`, `owc://schema` (including their Markdown description, inferred column types and per-column short descriptions, not their raw SQL), the desktop SQL sidebar and the desktop **Views** screen.
- **Read-only SQL:** `owc sql` and DataFusion remain strictly read-only (`CREATE VIEW` and `DROP VIEW` are rejected). Create, update or delete views with `owc view`, the desktop **Views** screen, or the approval-gated `save_view` and `delete_view` MCP tools.
- **Validation and dependencies:** View names match `[a-z][a-z0-9_]{0,63}`, output column names must be unique, and per-column descriptions must refer to output columns of the view. A view may reference another saved view up to 16 levels deep, and cycles are rejected on save. Editing a view validates its dependents so a breaking column change is rejected. Deleting a view follows SQL `RESTRICT` by default—failing with the names of any dependent views—unless `cascade` is requested.
- **Local storage and limits:** Definitions stay on this peer in `peer/views.json` (up to 256 views, 512 KiB total; deleting a view removes it and frees its slot). Other peers cannot list or read your views; when you query a view across remote indexers, private `views.*` names are stripped so remote holders see only the expanded base-table operations.
