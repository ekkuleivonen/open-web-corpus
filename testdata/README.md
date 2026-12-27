# Test data

Real responses from public websites, kept for repeatable fetcher, parser and flagger tests. The [test server](../testserver/README.md#replaytest) replays their status and body bytes, adjusting connection headers and redirect addresses. They let us test how the crawler records a fetch, how it reads each format, and what it does when a site declares the wrong type or character set.

Each batch is one archive, `batch-NNN.tar.gz`, and the tests and the test server read every one. Bodies are stored decoded where needed, and identifying header values are [removed](#removed-header-values), as described below.

Sizes use binary units: 1 KiB is 1,024 bytes and 1 MiB is 1,048,576 bytes.

## Unpacking a batch

```sh
tar -xzf testdata/batch-001.tar.gz -C /tmp
```

This makes `/tmp/batch-001/`.

## The parsers' fingerprints

`crates/parse/fingerprints.txt` keeps a fingerprint of the rows the parsers make from every text response in the batches. Each line names a response by its batch and its id, such as `batch-001/r042`, because ids are unique only within a batch. A new batch, or a response taken out, changes that file without changing any rows, so after either, run `make fingerprints` to write it again.

The fingerprints are taken under the limits a peer ships with. So if a change made a saved response exceed those limits, its rows would become `parse_limit_exceeded`, and the test would fail. The largest documents, in [batch 002](#batch-002), are there to keep that check near the limits. The parser version is raised only when the rows of a response already there or the parser libraries change.

## The flagger's flags

`crates/flagger/flags.txt` keeps the flags the flagger gives every response in the batches, `-` for none. A new batch, or a response taken out, changes it, so after either, run `make flags` to write it again. Every rule of the flagger must flag at least one saved response, so a new kind of guard page is added to a batch before its rule.

## Layout of a batch

```
batch-001/
  manifest.jsonl    one line per response, as a JSON object
  bodies/           one file per body, named by the SHA-256 of its bytes, no extension
```

Two responses with identical bodies share one body file. A response with no body (most redirects) has no file.

## How the responses were fetched

Each address was fetched once, with `curl`, from one machine. Each batch below says when. Redirects were not followed automatically: each redirect response is kept, and the address it pointed to was fetched as a separate response. The request headers sent are in each line of the manifest.

Bodies are stored **after** removing any `Content-Encoding` (gzip, br, zstd), because the crawler works on decoded bytes. The original `Content-Encoding` header is kept in `response_headers`, and `body_decoded` is `true` for these responses. Nothing else was changed: no re-encoding, no reformatting, no line-ending changes. A server replaying a decoded body must drop `Content-Encoding` and recalculate `Content-Length`, or compress the body again and set the headers accordingly.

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
| `large` | Body of 1,000,000 bytes or more (the saved tag uses a decimal threshold) |
| `sitemap`, `sitemap-index` | An XML sitemap or sitemap index |
| `feed` | RSS, RDF or Atom feed |
| `robots` | A `robots.txt` file |
| `json-ld` | JSON with a linked-data `@context` |
| `json-lines` | One JSON value per line |
| `not-text` | A body that is not text (PDF, image, archive); the crawler records these without their body |

## Removed header values

The value of every `Set-Cookie` header, and of headers that carry the fetching machine's network address or a visitor identifier (`x-client-ip`, `cdn-user-ip`, `x-analytics`, `x-iinfo`, `x-datadome-cid` and similar), was replaced with `[removed]`. The header name stays in place and is listed in `redacted_headers`. Responses whose body contained the fetching machine's address were left out of the batch.

## Batch 001

Fetched between 18:11 and 18:27 UTC on 6 December 2026. 248 responses from 169 hosts. 229 body files totalling 44.2 MiB, 9.2 MiB packed. 163 bodies arrived compressed and are stored decoded. 13 responses carry the `large` tag; 12 bodies are at least 1 MiB. The largest is 3.7 MiB.

The manifest records each response's format, status and tags. A response can have several tags, or none.

## Batch 002

Large real documents close to the fetch limit, to check that the original text stays readable even when parsing fails. Fetched between 06:45:44 and 06:45:45 UTC on 10 December 2026. Four responses from four hosts, 29 MiB unpacked, 6.4 MiB packed. Every body arrived compressed and is stored decoded.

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

## Batch 003

One guard page, for the fetcher's bot challenge check. Fetched at 04:00:57 UTC on 27 December 2026. `r001` is Fastly's client challenge, which `https://pypi.org/search/?o=&page=2&q=crawling` answered with status 200 instead of search results. The body is 3,038 bytes and arrived uncompressed.

## Who owns the responses

The files were served publicly by the sites named in the manifest and belong to their publishers. The project's MIT licence covers the project's own work, not them. Batch 002 lists each response's licence above.
