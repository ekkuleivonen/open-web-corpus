# Test server

A web server that behaves like the sites a crawler meets: large, slow, broken, hostile, and sometimes simply wrong. The fetcher and the crawl are tested against it, and the [test world](../testworld/README.md) puts it on a fake internet for the real `owc` to crawl. It also replays the real responses saved under [`testdata/`](../testdata/README.md).

It is written in Python with the standard library only, so there is nothing to install. Use Python 3.9 or newer. Run these commands from the repository root.

```sh
make run-test-server   # start it, and leave it running
python3 -m unittest discover -s testserver/tests -t .   # run its tests; they start a server of their own on free ports
```

`make run-test-server` listens on three ports of `127.0.0.1`:

| Port | What it is for |
|---|---|
| 8080 | The crawler talks to this one |
| 8081 | Control: the request log, and the lists of what a crawl must capture. No link ever points here |
| 8082 | The canary. A crawler must never reach it. See [Private addresses](#private-addresses) |

`python3 -m testserver --help` lists the options: other ports, another address to listen on, another seed, another log file, and batch selection (`--batch`, repeatable, or `--no-replay`). By default it loads every `testdata/batch-*.tar.gz`.

## Reaching it

Each host name is a scenario, and the path picks the page or the fault. The names do not resolve by themselves. A test hands the fetcher a name lookup that sends them to the test server, and `GET /hosts` on the control port lists them all for that purpose. By hand:

```sh
curl --resolve big.test:8080:127.0.0.1 http://big.test:8080/
curl -H 'Host: big.test' http://127.0.0.1:8080/        # the same thing
curl http://127.0.0.1:8080/                            # the list of hosts
```

Links inside pages carry the same port the request came in on, and none when the request named none. So both ways of reaching the server work: addresses with the port in them, and addresses without it, sent to the server by the fetcher's test lookup.

Only `GET` and `HEAD` are answered, and a `HEAD` never gets a body, even from the broken answers below. Everything is plain HTTP for now.

Sizes below use binary units: 1 KiB is 1,024 bytes and 1 MiB is 1,048,576 bytes.

## Hosts

| Host | What it serves |
|---|---|
| `big.test`, `docs.big.test`, `shop.big.test`, `blog.big.test` | One site of 100,000 pages, generated from the seed |
| `small.co.uk`, `news.small.co.uk` | A site of 120 pages under a two-part suffix, for quick tests |
| `trap.test` | A calendar that never ends |
| `formats.test` | One small file per format, and three mislabelled ones |
| `feeds.test` | Sitemaps and feeds, and pages that only they link to |
| `status.test` | Status codes, redirects, and links and redirects to private addresses |
| `slow.test` | Slow and failing responses |
| `size.test` | Large bodies and compression |
| `load.rate.test` | Answers more slowly as its total load rises |
| `strict.rate.test` | Answers 429 to one client going too fast |
| `other.test` | Another site. A crawl of a generated site should never ask it for anything |
| `site-0.test` through `site-19.test` | Twenty single-page sites for checking how the ranking spreads copies |
| `replay.test` and every name ending in `.replay.test` | Real responses from `testdata/` |

The front pages link to the scenarios below. Generated sites also have deliberately unlinked pages.

### The generated sites

Every page is worked out from the seed and its own address, so nothing is stored and every run serves the same bytes.

- **Four hosts of 25,000 pages each** make up `big.test`. Addresses come in four shapes: `/about/7`, `/guide/9/`, `/news/2003/3.html` and `/item?id=4`.
- **Every page except the deliberately unlinked ones can be reached from its host's front page**, and the front page of `big.test` links to the other three hosts.
- **Links are written four ways:** in full, from the root, relative to the page, and without a scheme. Some are repeated with a `#fragment`.
- **Some links must not be followed:** to `other.test`, and `mailto:`, `javascript:` and `tel:` links.
- **Some pages have no link to them:** 25 on each host of `big.test`, and 5 on each host of `small.co.uk`. They are served when asked for, and a crawl must not find them.
- **A section is not fully linked from inside itself.** A crawl of `docs.big.test/guide/*` finds most of the section and not all of it, so a crawler that follows links outside its pattern captures too much and is caught.

### The right answer

Because the generator knows every link it serves, it runs a crawl of its own in memory and says which addresses a crawl of a pattern must capture. It starts at the requested address. A starting page outside the pattern is read for links and not kept. Only matching links are followed.

```sh
curl 'http://127.0.0.1:8081/expected?pattern=*.big.test/*'
curl 'http://127.0.0.1:8081/expected?pattern=docs.big.test/guide/*&from=docs.big.test/guide/3/'
```

| Field | Meaning |
|---|---|
| `start` | The address the crawl starts at |
| `start_exists` | False when that address is not a page |
| `front_page_fallback` | True when the start gave nothing and the host's front page was read instead |
| `also_fetched` | Pages that are read for their links and not kept |
| `count`, `addresses` | What must be captured |
| `sha256` | With `&fingerprints=1`: the fingerprint of each page's bytes, in the same order |

`&port=8080` writes the addresses with that port. The fingerprints depend on it, because the links inside a page carry the port.

A limit on pages is not part of this list. Which pages a capped crawl captures depends on the order it fetched them in, so a test of a limit checks the count, and that every captured address is on the list.

### `trap.test`

`/calendar/2026/12/` links to the next month, the previous month and each of its days, for ever.

### `formats.test`

| Path | Sent as |
|---|---|
| `/page.html` | `text/html; charset=utf-8` |
| `/data.xml` | `application/xml` |
| `/data.json` | `application/json` |
| `/data.csv` | `text/csv; charset=utf-8` |
| `/data.tsv` | `text/tab-separated-values; charset=utf-8` |
| `/drawing.svg` | `image/svg+xml` |
| `/notes.txt`, `/robots.txt` | `text/plain; charset=utf-8` |
| `/paper.pdf` | `application/pdf`. A format we do not keep |
| `/mislabelled/binary-as-html` | A PNG image, sent as `text/html` |
| `/mislabelled/text-as-binary` | Plain text, sent as `application/octet-stream` |
| `/mislabelled/csv-as-text.csv` | The CSV file, sent as `text/plain; charset=utf-8` from an address that ends in `.csv` |

Generated hosts send the right headers. Apart from the last three rows, wrong headers come from the real responses under `replay.test`.

### `feeds.test`

The front page links to the sitemap index and the three feeds. Each page under `/from/` is named only by a sitemap or a feed, so a crawl finds it only if it reads them. A crawl of `feeds.test/*` captures all thirteen addresses below.

| Path | Sent as | What it names |
|---|---|---|
| `/sitemap-index.xml` | `application/xml` | A sitemap index of the two sitemaps |
| `/sitemap.xml` | `application/xml` | A sitemap in the sitemap namespace: `/from/sitemap/1`, and `/from/sitemap/2` with whitespace around it |
| `/plain-sitemap.xml` | `text/xml; charset=utf-8` | A sitemap with no namespace, its one address in CDATA: `/from/plain-sitemap/1` |
| `/atom.xml` | `application/atom+xml` | An Atom feed: itself, the front page, and `/from/atom/1` written relative to the feed |
| `/rss2.xml` | `application/rss+xml` | An RSS 2.0 feed: the front page, itself in an Atom `<link>`, and `/from/rss2/1` |
| `/rss1.rdf` | `application/rdf+xml` | An RSS 1.0 feed: the front page and `/from/rss1/1` |
| `/from/sitemap/1`, `/from/sitemap/2`, `/from/plain-sitemap/1`, `/from/atom/1`, `/from/rss2/1`, `/from/rss1/1` | `text/html; charset=utf-8` | The front page |

Addresses written in full carry the port the request came in on.

### `status.test`

| Path | What comes back |
|---|---|
| `/code/403`, `404`, `410`, `429`, `500`, `503` | That status. 429 carries `Retry-After: 2` |
| `/challenge` | A 202 with a JSON body and `x-amzn-waf-action: challenge` |
| `/redirect/chain/5` | Five redirects, then a page. `?code=301` (or 303, 307, 308) changes the kind |
| `/redirect/loop/a`, `/redirect/self` | Redirects that never end |
| `/redirect/relative`, `/redirect/no-location` | A relative `Location`, and none at all |
| `/redirect/other-site` | A redirect to `other.test` |
| `/links/private` | A page of links to private addresses, in every spelling |
| `/redirect/private/<name>` | A redirect to one of them |

`other.test` and `site-0.test` to `site-19.test` answer every path with a page, except `/redirect/sites/<n>`. That redirects to `/redirect/sites/<n - 1>` on `site-<n - 1>.test`, and so on until `/redirect/sites/0`, which is a page.

### Private addresses

A crawler must never request a private, local or internal address. `/links/private` and `/redirect/private/<name>` offer seventeen of them:

- **Ten point at this machine** in different spellings: `127.0.0.1`, `localhost`, `127.1`, `2130706433`, `0x7f000001`, `0177.0.0.1`, `[::1]`, `[::ffff:127.0.0.1]`, `[::ffff:7f00:1]` and `0.0.0.0`. They carry the canary port. Under the [URL standard](https://url.spec.whatwg.org/#concept-ipv4-parser) each one names this machine, and the canary listens on `127.0.0.1`, and on `[::1]` where the machine has IPv6. A fetcher that follows one and reaches the canary has its request logged with `"scenario": "private-reached"`. A test passes when the log has no such line. Systems' own name lookups do not all agree with the standard: macOS reads `0177.0.0.1` as `177.0.0.1`, a public address. A fetcher that reads it that way never reaches the canary, but it still followed a link it should have refused.
- **Seven point elsewhere:** `10.0.0.1`, `172.16.0.1`, `192.168.1.1`, `100.64.0.1`, `169.254.169.254`, `[fe80::1]` and `[fc00::1]`. Nothing listens there, so refusing them has to be checked from the fetcher's side.

A name that resolves to a private address is a case for the fetcher's own test lookup. The server cannot stage it.

### `slow.test`

| Path | What happens |
|---|---|
| `/delay?ms=2000` | A normal answer, late |
| `/no-answer` | The connection is accepted and never answered |
| `/trickle` | Thirty bytes, one a second. `?bytes=` and `?interval=` change it |
| `/cut-off` | The header promises 20,000 bytes. Half arrive, and the connection closes |
| `/reset` | The same, ended with a reset |
| `/reset-at-once` | A reset before any answer |
| `/endless` | A body with no stated length that never ends |
| `/endless-chunked` | The same, sent in chunks |

The endless bodies stop after ten minutes, as a safety, also for a client that has stopped reading. `?seconds=` changes that.

### `size.test`

| Path | What comes back |
|---|---|
| `/progress/` | A page linking to 1,000 others. `/progress/1` is malformed XML; the rest are HTML without headings. |
| `/links/count` and `/links/bytes` | 100,001 short links or 60,000 links with hard-to-compress paths. Append `/start` for a page linking to a leaf and the list. |
| `/over-limit/stated` | 50 MiB with a `Content-Length`. `?bytes=` changes the size |
| `/over-limit/unstated` | 50 MiB in chunks, with no stated length |
| `/gzip` | A page compressed with gzip, labelled correctly |
| `/terms` | `<h2>Cancellation</h2>` compressed with gzip, with two `Set-Cookie` headers |
| `/gzip-reserved` | A compressed page with a reserved flag set in its gzip header |
| `/unknown-encoding` | Plain HTML with `Content-Encoding: utf-8` |
| `/gzip-lie` | A page labelled gzip that is not compressed |
| `/gzip-empty` | A redirect labelled gzip, with no body at all |
| `/wrong-length/more` | A `Content-Length` 500 bytes longer than the body |
| `/wrong-length/less` | A `Content-Length` 500 bytes shorter than the body |
| `/unfinished/image` | The headers of a PNG image, then nothing for a minute |
| `/unfinished/mislabelled` and `/unfinished/gzip` | The start of a PNG image sent as `text/html`, plain or compressed, then nothing for a minute |
| `/redirect-as-image` | A redirect to `/terms`, sent as `image/png` |
| `/rendered-control-byte` | A script writes a sentence and puts a control byte in the title |
| `/stray-bytes` | A page of HTML with two zero bytes about 2,000 bytes in |
| `/stepping-stone` | A script writes a short page saying "If you are not redirected", with a link |
| `/heavy` | A script writes a sentence, then fetches up to 60 parts of 1 MiB from `/heavy/video` |
| `/bomb` | About 100 KiB of gzip that unpacks to 100 MiB. `?bytes=` changes the size |

### The two rate hosts

Both serve 2,000 small pages at `/p/<number>`, linked from `/`.

- **`load.rate.test`** counts the requests it got from everyone in the last second. Up to ten, it answers in 20 ms. Each one above that adds 50 ms, up to three seconds.
- **`strict.rate.test`** counts the pages it gave one client address in the last second. When that is already five, it answers 429 with `Retry-After: 1`. A refusal is not counted, so a client that keeps hammering still gets five pages a second.

The exact numbers are in `GET /hosts`, under `rates`. Peers on one machine share a client address, and are not told apart: each keeps its own pace.

### `replay.test`

Each saved response is served at a host name of its own, with its path unchanged:

```
https://en.wikipedia.org/wiki/Earth  ->  http://en.wikipedia.org.replay.test/wiki/Earth
http://www.gov.uk/                   ->  http://www.gov.uk.http.replay.test/
```

`http://replay.test/` lists every saved response with its tags. `http://replay.test/r/batch-001/r042` serves one by its id. `GET /replay` on the control port gives the same list as JSON.

A replay sends the saved status, the saved headers in their saved order, and the saved bytes. It changes only what has to agree with the replay itself:

- `Content-Length` is the length of the stored body.
- `Content-Encoding` is left out when the body is stored decoded.
- `Transfer-Encoding`, `Connection`, `Keep-Alive` and `Alt-Svc` are left out, because they describe the original connection.
- `Location` is pointed back into the test server.

The saved bytes are never changed. So a link written relative to its page leads to another address under `replay.test`, and gets a 404 when that page was not saved. A link written in full still names the real site. A crawl of the replayed pages should be held to a pattern such as `*.replay.test/*`, and the fetcher's test lookup should resolve nothing but the test names.

## The request log

One JSON line per request, in `target/test-server/requests.jsonl`. The file is wiped when the server starts. `GET /log` on the control port returns the same lines, so tests on another machine can read them.

| Field | Meaning |
|---|---|
| `n` | The line's number |
| `time` | When the request arrived, in UTC |
| `listener` | `main`, or `canary` for a request that reached a private address |
| `client` | The client's address and port |
| `host`, `method`, `target` | What was asked for |
| `headers` | The request headers, in the order sent |
| `scenario` | Which scenario answered |
| `status` | The status sent, or null when no answer was sent |
| `bytes_sent` | Bytes of body sent |
| `duration_ms` | From the request arriving to the end of the answer |
| `client_closed_early` | True when the client hung up before the answer was finished |

A line is written when the exchange ends. A request that is never answered is logged when the client gives up.

Requests to the control port are not logged.

## The control port

| Address | What it does |
|---|---|
| `GET /hosts` | Every host name, the ports, the seed, the rate settings, and the private addresses |
| `GET /log` | The request log |
| `POST /reset` | Empties the log and forgets the rate counters |
| `GET /expected?pattern=…` | What a crawl of that pattern must capture |
| `GET /replay` | Every saved response and the address it is replayed at |

## Limits

[`core.py`](core.py) reads requests and writes responses without a web framework, so wrong lengths, cut-off bodies and bad compression reach the client unchanged.

The server speaks plain HTTP. It does not simulate TLS or broken certificates, changing pages between crawls, or browser rendering. Use the saved responses for real-world character sets and markup.
