# Open Web Corpus: Schema

*The tables and columns available to SQL. Read the [overview](overview.md) first. The architecture says where each table's rows live ([storage](architecture/storage.md)) and how a query reaches them ([queries](architecture/queries.md)). Terms are defined in the [glossary](glossary.md).*

Everything a member can ask is asked in SQL against these tables. They are read-only. A query returns the rows it asked for and nothing else.

The eight corpus tables hold what was captured from the web. They work on one peer, and their columns are decided. The [distributed query design](architecture/queries.md#one-answer-from-many-peers) uses the same tables. Membership, peer factsheets and removals are not available as SQL tables today.

Query limits and failure behaviour are described in [queries](architecture/queries.md#limits-and-failures).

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

- **`captures` is every fetch**, failed ones included. Each has a `capture_id`.
- **`pages` is the present.** It has one row per address, pointing at that address's latest unflagged capture.
- **`documents` holds the whole text of each kept capture**, whatever its format.
- **`dom`, `links`, `json` and `csv` hold what the parsers made of it.** A capture that no parser reads has only its `documents` row. A failed parse also has only that row, with `parse_error` saying why. A successful parse can produce no rows in a particular table without an error.
- All five are keyed by `capture_id` and carry nothing else about the page. They cover kept captures regardless of whether `pages` points at them, so they hold history.
- **Each query reads a snapshot of what its peer has written.** A capture appears in these tables as soon as the peer has written it to its open file ([decision 33](decisions/033-open-files-and-segments.md)). So while a crawl runs, "latest" and "every fetch" mean the latest and every one written so far. `documents`, `dom`, `links`, `json` and `csv` show a capture once its rows are built, so for a moment a capture can be in `captures` and not yet in `links` ([decision 57](decisions/057-rows-beside-segments.md)).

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

Find who observed each version, including failed attempts. The peer id records who signed the observation, not independent proof that it was honest:

```sql
SELECT url, observed_at, peer, crawl, http_status, flags, content_sha256
FROM captures
WHERE url = 'https://example.com/'
ORDER BY observed_at, capture_id;
```

Look for identical kept bytes observed by different peers:

```sql
SELECT content_sha256, count(DISTINCT peer) AS peers, count(*) AS captures
FROM captures
WHERE url = 'https://example.com/' AND has_body
GROUP BY content_sha256
HAVING count(DISTINCT peer) > 1;
```

## Corpus tables

### `hosts`

One row per host name in the corpus.

| Column | Type | Meaning |
|---|---|---|
| `host` | text | The host name, such as `shop.example.com` |
| `site` | text | The [site](glossary.md#site), normally a registered domain. An IP address or a host consisting entirely of a suffix is its own site |
| `suffix` | text | The registry [suffix](glossary.md#suffix), ignoring private entries. `NULL` for an IP address |
| `pages` | integer | Its pages: the rows `pages` has for this host |
| `captures` | integer | Every fetch of this host, failed ones included |
| `first_observed_at` | timestamp | The earliest capture |
| `last_observed_at` | timestamp | The newest capture |
| `links_to` | map of text to integer | For each other site this host's pages link to, how many links. `{}`, not empty, when they link to no other site |

`hosts` shows the same captures as every other table, so while a crawl runs it changes as captures arrive ([decision 56](decisions/056-hosts-is-worked-out-when-asked.md)).

### `pages`

One row per address with at least one unflagged capture, unless its latest unflagged capture is a redirect. An address that now redirects is not a page, and its captures stay in `captures`. Equal observation times are ordered by `capture_id` ascending when selecting both the page and the latest attempt.

| Column | Type | Meaning |
|---|---|---|
| `url` | text | The address, in its normal form |
| `host` | text | Its host name |
| `site` | text | Its [site](glossary.md#site) |
| `capture_id` | text | Its latest unflagged capture |
| `observed_at` | timestamp | When that capture was made |
| `last_attempt_at` | timestamp | When the address was last fetched, whatever came of it |
| `last_attempt_http_status` | integer | The status of that last fetch |

A flagged capture never replaces a page. If the last attempt was flagged, `capture_id` still points at the last unflagged capture, and the two `last_attempt` columns show the last attempt.

### `captures`

One row per fetch.

| Column | Type | Meaning |
|---|---|---|
| `capture_id` | text | The capture's id: the SHA-256 of its deterministically encoded record, in hex. The signature is kept separately |
| `url` | text | The address, in its normal form |
| `host` | text | Its host name |
| `site` | text | Its [site](glossary.md#site) |
| `path` | text | The path part of the address |
| `query` | text | The query part of the address |
| `requested_url` | text | The address as it was linked or named, before it was put in its normal form |
| `redirect_url` | text | Where this response pointed, if it was a redirect. The crawl fetches that address as a capture of its own. |
| `observed_at` | timestamp | When the fetch was made, by the fetching peer's clock |
| `response_time` | integer | How long the answer took, in milliseconds, from sending the request to the end of the answer, or to where the fetcher stopped reading it, when it was cut off, too slow or too large. Empty when no answer came. |
| `http_status` | integer | The status the server returned |
| `flagged` | boolean | True when it has any flags, so it is not the real page |
| `flags` | array of text | Why it is not the real page, empty when it is. From the fetch: `refused`, `network_error`, `document_too_large`, `not_text` or `http_error`. From the [flagger](glossary.md#flagger), worked out when read: `blocked`, `login_wall`, `paywall` and `empty_shell` ([decision 59](decisions/059-the-flagger.md)) |
| `has_body` | boolean | True when text was kept |
| `media_type` | text | The media type the server declared |
| `format` | text | How it was read: `html`, `xml`, `json`, `csv`, `tsv`, or `unparsed`. Decided from the bytes where they prove it, otherwise from the media type, otherwise from an address that ends in `.csv` or `.tsv` ([storage](architecture/storage.md)) |
| `byte_length` | integer | Size in bytes of the fully read response body after decompression, before character decoding. Includes bodies rejected as `not_text` even though `has_body` is false. Null if the body was not fully read. |
| `content_sha256` | text | Fingerprint of the text. Two captures with the same fingerprint have the same text. |
| `crawl` | text | The crawl the fetch was part of |
| `peer` | text | The [peer id](glossary.md#peer-id) that signed the capture, not a member id or a holder’s address |

### `documents`

One row per capture whose text was kept: every capture where `has_body` is true.

| Column | Type | Meaning |
|---|---|---|
| `capture_id` | text | The capture the text came from |
| `text` | text | The whole document, turned into characters; available once its rows have been built |
| `parse_error` | text | Why the document has no rows, when a parser reads its format and made none: `parse_timed_out`, `parse_memory_exceeded`, `parse_crashed` or `document_malformed`. Empty otherwise. Only `document_malformed` is the same on every machine; the others can depend on the machine that parsed it ([decision 45](decisions/045-the-whole-text-is-always-there.md)) |

The characters come from a fixed rule for each format ([decision 44](decisions/044-how-a-document-becomes-characters.md)): a UTF-8 byte order mark if there is one, then the character set the server declared, then the one the document names itself (a `<meta>` in HTML, the declaration in XML), then UTF-8. JSON is always UTF-8. Bytes that do not decode are replaced. The document itself is kept as it came, so the text can be decoded again by a better rule. The parsers start from the same characters, and what they build can differ: where this text has `&amp;`, `dom` has `&`.

`documents` is always there. What a parser makes of a document is extra, in the four tables below. A capture has no rows there when no parser reads its format, or when `parse_error` says why: the document cannot be read (XML that is not well formed, CSV with broken quoting), or its parse was stopped at the time or the memory limit ([decision 45](decisions/045-the-whole-text-is-always-there.md)).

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

Every link inside the page's <nav> elements, for one capture:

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

## Not in the first version

Helper functions: reading a capture's visible text in one call, CSS selectors, an HTML table as rows, comparing two captures, and search. Until they exist, a page's text is read through `documents`, `dom`, `json` and `csv`.
