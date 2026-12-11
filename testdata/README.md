# Test data

Real responses from public web sites, kept so that a test server can replay them to the crawler: the same status, the same response headers and the same body bytes. They let us test how the crawler records a fetch, how it reads each format, and what it does when a site declares the wrong type or character set.

Each batch is one archive, `batch-NNN.tar.gz`, and the tests and the test server read every one. Nothing in it was edited, except for the header values listed under [Removed header values](#removed-header-values).

## Unpacking a batch

```sh
tar -xzf testdata/batch-001.tar.gz -C /tmp
```

This makes `/tmp/batch-001/`.

## The parsers' fingerprints

`crates/parse/fingerprints.txt` keeps a fingerprint of the rows the parsers make from every text response in the batches. Each line names a response by its batch and its id, such as `batch-001/r042`, because ids are unique only within a batch. A new batch, or a response taken out, changes that file without changing any rows, so after either, run `make fingerprints` to write it again.

The fingerprints are taken under the limits a peer ships with ([decision 45](../docs/decisions/045-the-whole-text-is-always-there.md)). So if a change made a saved response cost more memory or time than those limits allow, its rows would become `parse_memory_exceeded` or `parse_timed_out`, and the test would fail. The largest documents, in [batch 002](#batch-002), are there to keep that check near the limits. The parser version is raised only when the rows of a response already there change.

## The flagger's flags

`crates/flagger/flags.txt` keeps the flags the [flagger](../docs/glossary.md#flagger) gives every response in the batches, `-` for none. A new batch, or a response taken out, changes it, so after either, run `make flags` to write it again. Every rule of the flagger must flag at least one saved response, so a new kind of guard page is added to a batch before its rule.

## Layout of a batch

```
batch-001/
  manifest.jsonl    one line per response, as a JSON object
  bodies/           one file per body, named by the SHA-256 of its bytes, no extension
```

Two responses with identical bodies share one body file. A response with no body (most redirects) has no file.

## How the responses were fetched

Each address was fetched once, with `curl`, from one machine. Each batch below says when. Redirects were not followed automatically: each redirect response is kept, and the address it pointed to was fetched as a separate response. The request headers sent are in each line of the manifest.

Bodies are stored **after** removing any `Content-Encoding` (gzip, br, zstd), because the crawler works on decoded bytes. The original `Content-Encoding` header is kept in `response_headers`, and `body_decoded` is `true` for these responses. Nothing else was changed: no re-encoding, no reformatting, no line-ending changes. A server replaying a decoded body must either drop the `Content-Encoding` and `Content-Length` headers or compress the body again.

## Manifest fields

| Field | Meaning |
|---|---|
| `id` | Short id, stable within the batch, such as `r042` |
| `requested_url` | The address that was fetched |
| `final_url` | For a response that is part of a redirect chain: the last address of the chain. Otherwise null |
| `redirected_from` | The `id` of the redirect response that led here, or null |
| `redirects_to` | The `id` of the response fetched from this response's `Location`, or null |
| `observed_at` | When the request was sent (UTC) |
| `http_version` | `1.1` or `2` |
| `status` | The HTTP status code |
| `response_headers` | List of `[name, value]` pairs in the order served, duplicates kept. Over HTTP/2 the names arrive in lower case |
| `redacted_headers` | Names of headers whose value was replaced with `[removed]`, or null |
| `request_headers` | List of `[name, value]` pairs that were sent. Over HTTP/2, `Host` stands for the `:authority` field |
| `body_file` | Path of the body inside the batch, or null when there is no body |
| `byte_length` | Size of the stored body in bytes |
| `sha256` | SHA-256 of the stored body, or null when there is no body |
| `body_decoded` | `true` when the body arrived with a `Content-Encoding` and is stored decoded |
| `declared_media_type` | The media type in `Content-Type`, without parameters, lower case; null when there is no `Content-Type` |
| `actual_format` | What the bytes are: `html`, `xhtml`, `xml`, `json`, `jsonl`, `csv`, `tsv`, `text`, `pdf`, `png`, `jpeg`, `ico`, `zip` |
| `charset_declared` | The `charset` parameter of `Content-Type`, as written |
| `charset_in_document` | The first charset the document declares itself: `<meta charset>`, `<meta http-equiv>` or the XML declaration |
| `charset_actual` | The character set the bytes decode in without error: `us-ascii` when every byte is ASCII, otherwise `utf-8` or the legacy set that fits |
| `tags` | Labels from the vocabulary below |
| `note` | A short plain-language remark on what is unusual, or null |

`actual_format` and `charset_actual` were worked out from the bytes by a script, and the tagged responses were reviewed by hand. They can still be wrong; please report a case if you find one.

## Tags

| Tag | Meaning |
|---|---|
| `redirect` | A 3xx response |
| `mislabelled-type` | The declared media type does not match what the bytes are |
| `no-content-type` | A body without a `Content-Type` header |
| `charset-mismatch` | The header and the document, or two declarations inside the document, name different character sets |
| `non-utf8` | The text is in a legacy character set, not UTF-8 or plain ASCII |
| `bom` | The body starts with a UTF-8 byte order mark |
| `soft-404` | The page is gone but the server answers 200 (here: by redirecting to the home page) |
| `block-page` | A bot check, "prove you are human" page or refusal instead of the content asked for |
| `js-shell` | HTML that is a near-empty shell until JavaScript runs |
| `hydration` | HTML that carries a framework data payload for JavaScript to pick up |
| `old-html` | Hand-written or 1990s-style HTML |
| `malformed` | Markup with several stray or misnested end tags, or a CSV whose rows do not match its header |
| `large` | Body of 1 MB or more |
| `sitemap`, `sitemap-index` | An XML sitemap or sitemap index |
| `feed` | RSS, RDF or Atom feed |
| `robots` | A `robots.txt` file |
| `json-ld` | JSON with a linked-data `@context` |
| `json-lines` | One JSON value per line |
| `not-text` | A body that is not text (PDF, image, archive); the crawler records these without their body |

## Removed header values

The value of every `Set-Cookie` header, and of headers that carry the fetching machine's network address or a visitor identifier (`x-client-ip`, `cdn-user-ip`, `x-analytics`, `x-iinfo`, `x-datadome-cid` and similar), was replaced with `[removed]`. The header name stays in place and is listed in `redacted_headers`. Responses whose body contained the fetching machine's address were left out of the batch.

## Batch 001

Fetched between 18:11 and 18:27 UTC on 6 December 2026. 248 responses from 169 hosts. 229 body files, 47 MB unpacked, under 10 MB packed. 163 bodies arrived compressed and are stored decoded. 13 bodies are 1 MB or more; the largest is 3.9 MB.

### By actual format

| Format | Responses |
|---|---|
| html | 123 |
| text | 29 |
| xml | 29 |
| json | 22 |
| csv | 9 |
| xhtml | 8 |
| pdf | 4 |
| jsonl | 1 |
| tsv | 1 |
| jpeg | 1 |
| png | 1 |
| ico | 1 |
| zip | 1 |
| no body | 18 |

### By status

| Status | Responses |
|---|---|
| 200 | 183 |
| 202 | 2 |
| 301 | 22 |
| 302 | 10 |
| 303 | 1 |
| 307 | 3 |
| 400 | 1 |
| 403 | 10 |
| 404 | 13 |
| 410 | 1 |
| 500 | 1 |
| 503 | 1 |

### By tag

| Tag | Responses |
|---|---|
| redirect | 36 |
| feed | 18 |
| block-page | 15 |
| large | 13 |
| non-utf8 | 12 |
| robots | 12 |
| mislabelled-type | 9 |
| hydration | 8 |
| old-html | 8 |
| not-text | 8 |
| js-shell | 7 |
| malformed | 6 |
| bom | 4 |
| json-ld | 3 |
| no-content-type | 3 |
| sitemap | 2 |
| sitemap-index | 2 |
| soft-404 | 2 |
| charset-mismatch | 2 |
| json-lines | 1 |

A response can have several tags, or none.

## Batch 002

The largest real documents we found that fit the fetch limit, chosen to mark the edges of [decision 45](../docs/decisions/045-the-whole-text-is-always-there.md). Fetched between 06:45:44 and 06:45:45 UTC on 10 December 2026. Four responses from four hosts, 29 MiB unpacked, 6.4 MiB packed. Every body arrived compressed and is stored decoded.

| Id | Address | What it marks | Licence |
|---|---|---|---|
| `r001` | `https://cdn.jsdelivr.net/npm/world-atlas@2.0.2/countries-10m.json` | The most rows from a small file: a world map as TopoJSON | Public domain, derived from [Natural Earth](https://www.naturalearthdata.com/) |
| `r002` | `https://raw.githubusercontent.com/nvkelso/natural-earth-vector/master/geojson/ne_10m_coastline.geojson` | The most JSON text under the fetch limit: a coastline as GeoJSON, served as `text/plain` | Public domain, Natural Earth |
| `r003` | `https://en.wikipedia.org/wiki/Encephalartos` | The deepest tree: nested family trees | CC BY-SA 4.0, the authors of the Wikipedia article |
| `r004` | `https://html.spec.whatwg.org/` | A large page near the fetch limit: the HTML standard on one page | CC BY 4.0, WHATWG |

What parsing each one costs, measured on 10 December 2026 with the parse process of a release build, on an AMD Ryzen 9 9900X. Peak memory is the smallest memory limit under which the parse still gives rows, to the nearest MiB. Time is one parse under the shipped limits, so it depends on the machine.

| Id | Size | Rows | Deepest | Peak memory | Time |
|---|---|---|---|---|---|
| `r001` | 3.5 MiB | 1,463,840 `json` | | 372 MiB | 0.45 s |
| `r002` | 9.6 MiB | 1,290,746 `json` | | 421 MiB | 0.43 s |
| `r003` | 0.37 MiB | 7,438 `dom`, 715 `links`, 20 `json` | 244 levels | 5 MiB | 0.01 s |
| `r004` | 15.3 MiB | 742,525 `dom`, 69,504 `links` | 29 levels | 522 MiB | 0.83 s |

Under the shipped limits of 1 GiB and 30 seconds, the closest is `r004`, at about half the memory limit.

## Who owns the responses

The files were served publicly by the sites named in the manifest and belong to their publishers. The project's MIT licence covers the project's own work, not them. Batch 002 lists each response's licence above.
