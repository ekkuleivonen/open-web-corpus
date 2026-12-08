# Open Web Corpus: Schema

*The tables a member can query. Nothing here is built yet. Read the [overview](overview.md) first. The architecture says where each table's rows live ([storage](architecture/storage.md)) and how a query reaches them ([queries](architecture/queries.md)). Terms are defined in the [glossary](glossary.md).*

Everything a member can ask is asked in SQL against these tables. They are read-only. A query returns the rows it asked for and nothing else.

The tables come in two sets:

- **Corpus tables** hold what was captured from the web. The eight tables and their columns are decided.
- **Network tables** hold the state of the network itself. Their columns are proposed, and the names are working names.

Types are written plainly: text, integer, timestamp (always UTC), boolean, map, array.

## How the corpus tables fit together

```
hosts ──< pages ──1 captures ──< dom
                         │──< links
                         │──< json
                         │──< csv
                         └──< unparsed
```

- **`captures` is every fetch**, failed ones included. Each has a `capture_id`.
- **`pages` is the present.** It has one row per address, pointing at that address's latest complete capture.
- **`dom`, `links`, `json`, `csv` and `unparsed` hold what was inside each capture.** They are keyed by `capture_id` and carry nothing else about the page. They cover every capture, so they hold history.

So a question about the present joins a content table to `pages`, and a question about history joins it to `captures`:

```sql
-- every second-level heading on one site, in its latest version
SELECT p.url, p.observed_at, d.text
FROM dom d
JOIN pages p USING (capture_id)
WHERE p.site = 'example.com' AND d.name = 'h2';
```

```sql
-- the same headings in every version ever captured
SELECT c.url, c.observed_at, d.text
FROM dom d
JOIN captures c USING (capture_id)
WHERE c.site = 'example.com' AND d.name = 'h2';
```

## Corpus tables

### `hosts`

One row per host name in the corpus.

| Column | Type | Meaning |
|---|---|---|
| `host` | text | The host name, such as `shop.example.com` |
| `site` | text | The registered domain it belongs to, such as `example.com` |
| `suffix` | text | The part anyone can register under, such as `com` or `co.uk` |
| `pages` | integer | Addresses with at least one complete capture |
| `captures` | integer | Every fetch of this host, failed ones included |
| `first_observed_at` | timestamp | The earliest capture |
| `last_observed_at` | timestamp | The newest capture |
| `bytes` | integer | Size of the text kept |
| `links_to` | map of text to integer | For each other site this host's pages link to, how many links |

`hosts` describes finished crawls. A crawl that is still running shows up in `crawl_requests`.

### `pages`

One row per address with at least one complete capture, unless its latest complete capture is a redirect. An address that now redirects is not a page, and its captures stay in `captures`.

| Column | Type | Meaning |
|---|---|---|
| `url` | text | The address, in its normal form |
| `host` | text | Its host name |
| `site` | text | Its registered domain |
| `capture_id` | text | Its latest complete capture |
| `observed_at` | timestamp | When that capture was made |
| `last_attempt_at` | timestamp | When the address was last fetched, whatever came of it |
| `last_attempt_http_status` | integer | The status of that last fetch |

A failed fetch never replaces a page. If the last attempt failed, `capture_id` still points at the last complete capture, and the two `last_attempt` columns show the failure.

### `captures`

One row per fetch.

| Column | Type | Meaning |
|---|---|---|
| `capture_id` | text | The capture's id: the SHA-256 of its signed record, in hex |
| `url` | text | The address, in its normal form |
| `host` | text | Its host name |
| `site` | text | Its registered domain |
| `path` | text | The path part of the address |
| `query` | text | The query part of the address |
| `requested_url` | text | The address as it was linked or named, before it was put in its normal form |
| `redirect_url` | text | Where this response pointed, if it was a redirect. The crawl fetches that address as a capture of its own. |
| `observed_at` | timestamp | When the fetch was made, by the fetching peer's clock |
| `http_status` | integer | The status the server returned |
| `is_complete` | boolean | True when the page came back whole and was read fully |
| `error` | text | Why not, when it is not complete: `http_error`, `network_error`, `too_large`, `not_text` or `refused` |
| `has_body` | boolean | True when text was kept |
| `media_type` | text | The media type the server declared |
| `format` | text | How it was read: `html`, `xml`, `json`, `csv`, `tsv`, or `unparsed`. Decided from the bytes where they prove it, otherwise from the media type ([storage](architecture/storage.md)) |
| `byte_length` | integer | Size of the text |
| `content_sha256` | text | Fingerprint of the text. Two captures with the same fingerprint have the same text. |
| `crawl` | text | The crawl the fetch was part of |
| `peer` | text | The id of the peer that made the fetch |

### `links`

One row per link found in an HTML page or a sitemap.

| Column | Type | Meaning |
|---|---|---|
| `capture_id` | text | The capture it was found in |
| `node_index` | integer | The `dom` node that is the link |
| `raw_href` | text | The link as written in the page |
| `anchor_text` | text | The link's text, up to 512 characters |
| `target_url` | text | The address it points to, resolved and in its normal form. `raw_href` keeps it as written. |
| `target_host` | text | That address's host name |
| `fragment` | text | The part after `#`, if any |

### `dom`

One row per node of an HTML or XML page: every element, run of text and comment.

| Column | Type | Meaning |
|---|---|---|
| `capture_id` | text | The capture the node came from |
| `node_index` | integer | Its place in document order |
| `parent_index` | integer | The `node_index` of the node that encloses it |
| `subtree_end_index` | integer | The `node_index` of the last node inside it |
| `sibling_index` | integer | Its place among its siblings |
| `depth` | integer | How deep it is in the tree |
| `kind` | text | `element`, `text`, `comment` and so on |
| `name` | text | For an element: `h1`, `p`, `a`, `td` and so on |
| `namespace` | text | For XML |
| `value` | text | For a text or comment node: its content |
| `attributes` | map of text to text | For an element: its attributes |
| `text_direct` | text | The node's own text |
| `text` | text | The text of everything inside it |

Everything inside a node is the range from its `node_index` to its `subtree_end_index`, so no recursion is needed:

```sql
-- every link inside the page's <nav> elements, for one capture
SELECT l.target_url
FROM dom nav
JOIN links l
  ON l.capture_id = nav.capture_id
 AND l.node_index BETWEEN nav.node_index AND nav.subtree_end_index
WHERE nav.capture_id = '…' AND nav.name = 'nav';
```

### `json`

One row per value in a JSON response. Nothing is guessed: no types are inferred beyond what JSON itself says.

| Column | Type | Meaning |
|---|---|---|
| `capture_id` | text | The capture the value came from |
| `value_index` | integer | Its place in document order |
| `parent_index` | integer | The `value_index` of the object or array that holds it |
| `path` | text | Where it sits, as a JSON array such as `["jobs",null,"title"]`, where `null` stands for any position in an array |
| `array_indices` | array of integer | The actual positions for each `null` in the path |
| `kind` | text | `object`, `array`, `string`, `number`, `boolean` or `null` |
| `raw` | text | The value as written. Empty for objects and arrays. |
| `string_value` | text | For a string: its content, unescaped |

### `csv`

One row per record in a CSV or TSV response. No header row is assumed and no types are inferred.

| Column | Type | Meaning |
|---|---|---|
| `capture_id` | text | The capture the record came from |
| `row_index` | integer | Its place in the file |
| `cells` | array of text | The record's cells |
| `raw` | text | The record as written |

### `unparsed`

One row per kept capture that no parser reads: plain text, formats without a parser yet, and text sent with the wrong media type. Its `format` in `captures` is `unparsed`.

| Column | Type | Meaning |
|---|---|---|
| `capture_id` | text | The capture the text came from |
| `text` | text | The whole document, decoded into characters |

The characters are decoded by a fixed rule: the byte order mark if there is one, otherwise the charset the server declared, otherwise UTF-8. Bytes that do not decode are replaced. The document itself is kept as it came, so the text can be decoded again by a better rule.

```sql
-- which media types end up unparsed, and how often
SELECT media_type, count(*) AS n
FROM captures
WHERE format = 'unparsed'
GROUP BY media_type
ORDER BY n DESC;
```

## Network tables

### `peers`

One row per peer.

| Column | Type | Meaning |
|---|---|---|
| `peer` | text | The peer's id |
| `group_id` | text | The id of the group it belongs to |
| `reach` | text | How other peers can connect to it: `open`, `easy` or `hard` |
| `storage_offered` | integer | Storage it offers |
| `storage_used` | integer | Storage it is using |
| `bandwidth_offered` | integer | Bandwidth it offers per day |
| `cores` | integer | Processor cores it offers |
| `memory` | integer | Memory it offers |
| `online_share` | number | The share of time it has been online |
| `reliable` | boolean | Whether it counts as a reliable peer |
| `last_seen` | timestamp | When it was last online |
| `has_browser` | boolean | Whether it has a browser it can use |
| `captures_made` | integer | Fetches it has made |

### `members`

One row per member.

| Column | Type | Meaning |
|---|---|---|
| `member` | text | The member id |
| `first_seen_at` | timestamp | When the member id first appeared in the network |
| `is_admin` | boolean | Whether they are an admin |

### `crawl_requests`

One row per crawl request. This is where the progress of a crawl is seen.

| Column | Type | Meaning |
|---|---|---|
| `crawl_request_id` | text | The crawl request's id |
| `pattern` | text | The address pattern asked for |
| `site` | text | The site the pattern belongs to |
| `limit` | integer | The most pages to capture, if one was set |
| `from_url` | text | The starting page, if one was named |
| `requested_by` | text | The id of the member who asked |
| `requested_at` | timestamp | When |
| `crawl` | text | The crawl that serves it |
| `state` | text | `waiting`, `crawling`, `paused` or `done` |
| `captured` | integer | Pages captured so far |
| `pending` | integer | Pages found and not yet fetched |

### `flags`

One row per flag. A flag stays after the content is gone.

| Column | Type | Meaning |
|---|---|---|
| `flag_id` | text | The flag's id |
| `target` | text | What was flagged: a capture id, an address or a host |
| `target_kind` | text | `capture`, `page` or `host` |
| `claim` | integer | The number of the claim made |
| `note` | text | The flagger's note, up to 280 characters |
| `flagged_by` | text | The id of the member who flagged |
| `flagged_at` | timestamp | When |
| `state` | text | `removed`, or `open` if most members were not for removal |
| `votes_for` | integer | Members whose principles were for removal |
| `votes_against` | integer | Members whose principles were against |
| `members` | integer | Members on the member list when it was counted |

### `votes`

One row per member per flag. Votes are worked out from `principles`, not stored.

| Column | Type | Meaning |
|---|---|---|
| `flag_id` | text | The flag |
| `member` | text | The member id |
| `verdict` | text | `for` or `against` removal |

### `principles`

One row per member, per claim, per change.

| Column | Type | Meaning |
|---|---|---|
| `member` | text | The member id |
| `claim` | integer | The claim's number |
| `verdict` | text | `for` or `against` removal |
| `changed_at` | timestamp | When the member set it |

### `removed_captures`

One row per removed capture and crawl request that asked for it. Nothing else of a removed capture is kept.

| Column | Type | Meaning |
|---|---|---|
| `flag_id` | text | The flag that removed it |
| `url` | text | Its address |
| `peer` | text | The peer that had fetched it |
| `observed_at` | timestamp | When it had been fetched |
| `requested_by` | text | A member whose crawl request it was fetched for |

## One function

`me()` is the asking member's own id, for queries such as `WHERE requested_by = me()`.

## Not in the first version

Helper functions: reading a capture's visible text in one call, CSS selectors, an HTML table as rows, comparing two captures, and search. Until they exist, a page's text is read through `dom`, `json`, `csv` and `unparsed`.
