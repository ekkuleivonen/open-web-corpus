---
topic: storage
summary: "Captures, text only, parts, segments, copies, repair, and what happens when the network is full."
decisions: [8, 11, 12, 24, 29, 31, 33, 34, 37, 38, 41, 42, 44, 45, 46, 47, 48, 49, 50, 56, 57, 65, 70]
---

# Storage

What is kept of each fetch, and how it is spread over peers so that it survives and can be queried.

## What is stored

| Thing | Meaning |
|---|---|
| Capture | One fetch of one address at one moment, whether it succeeded or failed. Never changed. |
| Document | The text that came back: the response body after any compression is undone, and before any decoding of characters. Its fingerprint covers exactly those bytes. |
| Note | A signed statement made later: a crawl request, a removal, a change to the network record. |
| Rows | What the parsers make of a document: `dom` and `links` for HTML and XML, `json` for JSON and for the JSON inside pages, `csv` for CSV and TSV. Each set of rows carries the version of the parsers that made it. |

A **capture record** holds the address, the time, how long the answer took, how it was fetched, what went wrong, if anything, the request and response headers, the fingerprint and size of the document, the capture it follows from if it was a redirect, the crawl it was made in, and the id of the peer that fetched it. The peer signs it. The record has a version number from the start, and room for later fields such as the fetch method of a rendered page, so it can grow without breaking older captures. Its encoding, its id and its signature are set out in decision 34. *(Decided)*

**The capture record, version 1.** Each field has a fixed number, which is its key in the encoding. A field with no value is left out.

| Key | Field | Value |
|---|---|---|
| 0 | `version` | 1 |
| 1 | `url` | The address, in its normal form |
| 2 | `requested_url` | The address as it was linked or named |
| 3 | `observed_at` | When the request was sent: whole nanoseconds since 1970, UTC, by the fetching peer's clock |
| 4 | `crawl` | The crawl it was fetched in |
| 5 | `fetch_method` | How it was fetched: `http` |
| 6 | `http_status` | The status, if an answer came |
| 7 | `flag` | `refused`, `network_error`, `document_too_large`, `not_text` or `http_error`, if the fetch went wrong |
| 8 | `request_headers` | The headers sent: a list of name and value byte strings, in order |
| 9 | `response_headers` | The headers received, the same way |
| 10 | `redirect_url` | Where a redirect pointed |
| 11 | `follows` | The capture id of the redirect that led here |
| 12 | `media_type` | The media type the server declared |
| 13 | `format` | `html`, `xml`, `json`, `csv`, `tsv` or `unparsed`, when text was kept |
| 14 | `byte_length` | The size of the document, after compression is undone |
| 15 | `fingerprint` | The SHA-256 of the document, when text was kept |
| 16 | `peer` | The peer id of the peer that fetched it |
| 17 | `response_time` | How long the answer took: whole milliseconds from sending the request to the end of the answer, or to where the fetcher stopped reading it, if an answer came |

The part and the sequence number are not in the record: they are kept beside it (decision 33). When a capture is removed, the whole record goes, and the removal keeps the trace (see [removal](removal.md)).

**Text only.** A response is kept only if it is text: HTML, CSV, JSON, plain text and the like. The bytes decide, never the media type the server declared, because servers often declare the wrong one. A document is text if it has no control bytes (`0x00–0x08`, `0x0B`, `0x0E–0x1A`, `0x1C–0x1F`, the "binary data bytes" of the WHATWG MIME Sniffing Standard) anywhere in it. An empty document is text. For anything else, the capture is recorded with the flag `not_text`, its media type and its size, and the body is not kept. No character decoding is needed for the check: UTF-8 and the older encodings never use those bytes for text. *(Decided)*

**The format.** How a kept document is read is decided at capture, and recorded in `format` beside the media type. *(Decided)*

1. A format proven from the bytes comes first. After an optional UTF-8 byte order mark and whitespace, a document that starts with one of the HTML patterns of the WHATWG MIME Sniffing Standard, such as `<!doctype html`, `<html` or `<!--`, is `html`, and one that starts with `<?xml` is `xml`. A document that parses whole as JSON, with an object or an array at the top, is `json`.
2. A proven format beats the media type, except that a page declared as HTML that looks like XML stays `html`.
3. Otherwise the media type decides, if it names a format the parsers read: `text/html` is `html`; `application/xml`, `text/xml` and any `…+xml` are `xml`; `text/csv` and `application/csv` are `csv`; `text/tab-separated-values` is `tsv`. JSON is used only when the bytes parse.
4. Otherwise the address decides, for CSV and TSV only: when the media type is `text/plain` or `application/octet-stream` and the path of the capture's address ends in `.csv` or `.tsv`, the format is `csv` or `tsv`. File hosts send every file under those two types.
5. Otherwise the format is `unparsed`, and no parser reads it.

This matters at capture and not only for the tables: the fetching peer finds links in what it reads as HTML or XML, so an HTML page sent as `text/plain` still has its links followed. The media types that pile up under `unparsed` show which parsers to add next. Since rows are rebuilt from the kept text, adding one needs no new fetching.

Accepted for now: a text document with one stray control byte is not kept, nor is UTF-16, which uses zero bytes. CSV and TSV sent with the wrong media type from an address that does not end in `.csv` or `.tsv`, and other text sent with the wrong media type, are read as `unparsed`.

**Flags.** A capture carries a list of flags, each one a reason it is not the real page. The fetch records at most one: `refused` (a rule of the network forbade the fetch), `network_error`, `document_too_large`, `not_text` or `http_error`. The flagger adds `blocked`, `login_wall`, `paywall` and `empty_shell` each time the capture is read, by fixed rules on its status, its headers and phrases in its text, so a better flagger judges old captures again. A flagged capture keeps its document like any other. *(Decided: see decision 59.)* A redirect is an unflagged capture of its own address, recorded with where it pointed. The crawl fetches that address as a capture of its own, so each hop belongs to its own address, and an address whose latest capture is a redirect is not a page. A site that answers with an error or a bot blocker's page is captured exactly as served.

**Time** comes from the observing peer's clock. A peer whose operating system reports an unsynchronized clock does not crawl.

## How it is kept

**A site does not have to fit on one peer.** A site is split into **parts** by normal-form address, ordered by reversed ASCII host labels (`shop.eu.example.com` as `com`, `example`, `eu`, `shop`), then path, then query, then scheme, then port, encoded with `0x00` separators so byte order matches piece-by-piece order. Every site starts as one part covering the whole row, and every capture of a page, from every crawl, goes to the one part whose stretch covers it, so a page's whole history always sits together. A site's parts form an unbroken chain from start to end with no gap and no overlap. Each part is a series of **segments** of bounded size, and all the segments of a part are kept by the same peers, as many as the network record asks for where that many are willing. A large site is spread over many parts and many peers, and the list of which peers hold which part is kept in its shelf's catalogue. *(Decided: see decision 70.)*

**Splitting a part.** When a part's sealed segments pass 1 GiB on disk (the compressed bytes peers copy, a starting setting in the network record), and splitting would leave at least a quarter of the part's uncompressed bytes on each side, it is cut in two just before the address where its uncompressed bytes reach half, keeping all captures of an address together; otherwise it stays oversized. The sealing peer seals the open file and names the exact sealed segments and cut address while the shelf's active librarian pauses new leases for the site. Participating holders rewrite those segments locally into the two new parts (cutting segments at 64 MiB of documents) and cut the new rows folders from the old ones by capture id without parsing again. Once two holders confirm matching new segment fingerprints (or one for a one-copy part), the librarian commits one swap listing only the confirming holders and resumes leases, or aborts if too few confirm before the timeout. Both halves keep the old sealing peer until one half is moved afterward using the normal copy-and-drop routine, and old parts are deleted once running queries finish. *(Decided: see decision 70.)*

Keeping a page's history together is what makes several things cheap: finding the latest version of a page, and comparing it with the one before.

**Rows.** The peer that fetches a page parses it there and then, to find its links. Rows are built by each holder from the text, with the same fixed parsers, so copies carry only the compressed text. That saves bandwidth, since rows are larger than the text. Rows depend only on a document and three things in its capture record: the format, the character set the server declared, and the address that links are read against. Whether a peer finishes the parse within its time and memory can depend on the machine (decision 45); the rows of a finished parse cannot. So every holder that finishes a parse builds the same rows for that capture. A holder that stops a parse keeps the text with no rows, and nothing makes it agree with a holder that finished, so a query can differ by such a document (decision 45). *(Decided: parse during ingestion, copies carry text only. See decision 11.)*

**How a document is read.** *(Decided: decisions 44 to 50.)*

- **Characters first.** Each format has one fixed order for finding its character set: the byte order mark, the header, what the document says of itself, then UTF-8. Nothing is guessed from the bytes (decision 44).
- **The whole text is always there.** Every kept capture has a row in `documents`. What a parser makes of it is extra. A document that cannot be read, or whose parse is stopped, has no rows, and its row in `documents` says why (decision 45).
- **Three limits, and a process for each parse.** A peer limits how big a document it fetches (24 MiB), and how much memory (1 GiB) and time (30 seconds) one parse may use, until a network record sets other numbers. Each document is parsed in a process of its own, which the peer stops when the time or the memory is used up. Rows, text and the depth of a tree are not limited (decision 45). The process counts the memory the parsers ask for, the bytes of every allocation they make and not everything the operating system gives the process, and refuses any more past the limit; the peer stops it at the time limit, and tells a crash from either. A new process is started for each document, and its rows come back through its output. *(Proposed: how the process is built.)*
- **HTML and XML become a tree** in `dom`. HTML is read the way a browser with scripting on builds it. XML is read strictly and may declare nothing of its own, so a document cannot make the parser read a file, fetch an address or expand without end. A node's text is a slice of the page's text (decision 47).
- **Links** come from the same parser the crawl uses: from HTML, XHTML, sitemaps and feeds, and only those that point to an `http` or `https` address (decision 48).
- **JSON becomes one row per value**, as written, for a JSON document and for every script in a page whose whole text is JSON. One reader proves JSON at capture and builds the rows (decision 49).
- **CSV and TSV are read strictly**, with no header, no types and no guessed delimiter (decision 50).
- **One parser version** covers all of it, raised whenever any row would come out different (decision 46).

**Rows folders.** Each holder keeps a segment's rows in a **rows folder** beside it: one Parquet file for each of `documents`, `dom`, `links`, `json` and `csv`, named by the segment and the parser version. While the open file grows, a task of the peer's own parses new captures into small **piece folders** of up to 64 captures each, finished rows folders that never change. When the open file seals, the pieces are merged into the segment's rows folder and only the captures no piece covers are parsed. A segment that arrives from another holder, or a new parser version, gets its rows folder built from the segment. Rows are never copied. Two columns are not kept a second time: `documents.text` is the kept document turned into characters when a query reads it, and a node's `text` in `dom` is cut from the page's text, which is kept once, in node 0. Storage per page is measured once there is real data to measure, and `json` is the table to watch: it makes about one row for every 30 bytes of JSON. *(Decided: see decision 57.)*

**Open files first.** A capture is recorded once it is written to its part's open file and flushed to disk. The open file seals into a segment when the part's open documents would pass 64 MiB, when a crawl ends, or when its part splits. Queries read open files too, so a capture can be queried as soon as a holder has written it, and two holders can answer a moment apart while a crawl runs. Each query reads one snapshot of segments, pieces and open files, and sealing keeps the open file: it and its pieces are deleted only once no query that started before the segment's rows were built is still running. Pieces are deleted when the store opens, and built again. If the program stops midway, the store carries the complete rows of the old open file into a new one when it opens again, so nothing recorded is lost. *(Decided: see decisions 33 and 70.)*

**Segments never change, except by removal or a split.** A segment is named by the fingerprint of its capture ids in sequence order, so any copy is as good as any other, whatever its file bytes, and a query can use whichever holder answers. A removal rewrites the segments it touches under new fingerprints and deletes the old copies, and a split rewrites a part's segments into the two new parts (decision 70). *(Proposed)*

**How many copies.** The network record says how many copies of each part are kept, three to start with. That is the aim, not a condition for crawling. *(Decided: see decision 42.)*

- **Safe at two.** The peer that fetched a page keeps its capture until two peers have stored it. The sealing peer numbers each capture and passes it at once to every other holder of the part, which write it to their own open files in that order and seal the same segments. It confirms the capture to the fetching peer once a second holder has it. A holder that was away, or joins later, copies the segments it lacks and asks for the captures of the open file it missed.
- **Fewer when it must be.** A part is held only by peers whose site minimum the site meets, and by the peers of the members who asked for the site (see [crawling](crawling.md)). When only two are willing it has two copies. When only the asking member's own peer is willing it has one, and that peer confirms a capture once it has stored it itself. The crawl runs all the same, and `owc status` says how many copies there are. A peer that leaves the network while it holds the only copy of a part takes that part with it, and is told so first.
- **Topped up.** On a regular round, a site's librarian looks for a willing peer for every part that has fewer copies than the network asks for. The one routine covers a copy that was lost, a site whose numbers rose, and a peer that joined or changed its site minimum. To start with, the round runs once a day and whenever a crawl of the site finishes. *(Decided: the routine. Proposed: the pace.)*

**Where copies go.** *(Proposed)*

- A peer is given no more data than it can compute on. Each network sets how much computing a peer needs per amount of data held. *(Decided)*
- The copies that must survive sit on peers that are reliably online, and are repaired when lost. Copies on peers that come and go are extras that make queries faster. They are never repaired. Where no reliable peer is willing to hold a site, its copies sit on the willing peers there are, and one of them seals.
- One copy of every part sits on an open peer, where one is willing to hold it, so that any peer can reach it, whatever its own connection. If too much data piles up on the open peers, this rule changes. *(Decided: see decision 42.)*
- Copies are spread across different members' peers, so no one member holds every copy of a part, and across different places and regions where possible. A site that only one member's peers will hold is the exception.
- A new copy is pulled in small pieces from every other holder at once, as BitTorrent does, so repair speeds up as holders are added and no single peer carries it. A holder that cannot be connected to is left out, and the pieces come from the others.
- How soon a missing copy is replaced depends on how many are left. With most copies still there, the network waits, because the holder is probably asleep. With one lasting copy left, it repairs at once. The waiting times are found in practice, in N1a. *(Decided: be careful not to lose data. Proposed: the rule.)*

There are no private copies and no private data. Nothing is dropped to make room.

**When the network is full, it stops.** Full means the reliable peers' storage, where the lasting copies live. Spare disk on laptops does not help. Some of it is always kept free for making new copies when a peer leaves. When the rest is used up, new crawls do not start and running crawls pause, keeping their unfinished work, until space returns. A site that no reliable peer is willing to hold is the exception: its crawl pauses when the peers that are willing to hold it are full. A member's status says which resource the network is short of, and anyone can see it in `peers`. That is the signal to bring in more members. This is a community effort, and a network grows by its members growing it. *(Decided: stop when full. Proposed: the rest.)*

## Weaknesses accepted on purpose

Named, and not built against until they are seen. *(Decided)*

| Weakness | What we would do if it is misused |
|---|---|
| A peer can claim storage it does not provide. | Ask for random stored items and compare. |
