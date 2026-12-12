---
topic: storage
summary: "Capture durability, derived rows, parts, copies, repair and removal."
decisions: [8, 11, 12, 16, 24, 29, 31, 33, 34, 37, 38, 41, 42, 44, 45, 46, 47, 48, 49, 50, 57, 59, 70]
---

# Storage

Storage keeps the evidence of each fetch and builds queryable rows from it. This page describes the design; **Decided**, **Proposed** and **Open** mark how settled a choice is, not whether it is implemented.

## Evidence and derived data

A capture is one fetch of one address at one moment, including a failed fetch. Its signed capture record describes the request, response, observing peer and time. A document is the response body after compression is undone, before character decoding. Its fingerprint covers exactly those bytes. The store keeps the signed encoding and signature unchanged, with the document when one was kept. The part and sequence number sit beside the record, so moving a capture does not change its identity. *(Decided: [capture identity and encoding](../decisions/034-signed-captures.md), [filing captures](../decisions/033-open-files-and-segments.md).)*

Rows are derived data. Each holder builds them from its documents and capture records, under one parser version. They can be rebuilt without another fetch. A note is a separate signed statement, such as a crawl request or removal; it does not amend a capture. The [schema](../schema.md) defines the tables and columns.

| Kept object | Purpose | If it is lost |
|---|---|---|
| Capture record, signature and document | Evidence of the fetch | Another holder must supply it; parsing cannot recover it |
| Rows folder | A segment's rows for one parser version | Rebuild from the segment |
| Piece folder | Finished rows for a small run of captures in an open file | Rebuild from the open file or segment |

There are no private corpus copies or private corpus data. Each peer holds its share and fetches other data when needed; large objects are not sent to every peer just in case. Small shared state used to find peers has different rules, described in [networking](networking.md) and [decision 24](../decisions/024-fetch-when-needed.md).

### What a fetch keeps

Only text bodies are kept. The whole decompressed body is checked for the control bytes listed in [decision 29](../decisions/029-text-and-format.md); the declared media type does not decide whether it is text. An empty body passes. A binary body leaves a capture with `not_text`, its media type and size, but no document. A document over the fetch limit likewise leaves a capture with `document_too_large` and no document. The starting limit is 24 MiB. *(Decided)*

A stray control byte rejects an otherwise textual body, and UTF-16 is rejected because it uses zero bytes. Format detection is a separate step: proven bytes take precedence, with the HTML exception, then supported media types, then CSV or TSV filename hints under the permitted media types, then `unparsed`. [Decision 29](../decisions/029-text-and-format.md) owns that order and its accepted misclassifications. A format is recorded at capture, because the fetching peer also needs it to find links; an HTML page served as `text/plain` can still lead the crawl onward.

A kept error page or bot blocker's page remains exactly what the server served. The fetch records at most one failure flag; the flagger evaluates additional flags when a capture is read, so improved rules judge old captures again. A flag alone does not discard a kept document. See [decision 59](../decisions/059-the-flagger.md). A redirect is an unflagged capture of its own address; the crawl follows its target separately, and an address whose latest capture is a redirect is not a page ([decision 31](../decisions/031-redirects.md)).

Observation time comes from the fetching peer's clock. A peer whose operating system reports an unsynchronised clock does not crawl.

## From an open file to a segment

A site is divided into parts, and every capture of one normal-form address belongs to the same part. Each part has one sealing peer, which assigns sequence numbers from 1 without gaps. Sequence order determines segment boundaries on every holder. *(Decided)*

1. A holder appends the capture to its part's open file, in Arrow streaming format, and flushes it to disk. Only then does it count as recorded on that holder.
2. Queries can read it immediately in `captures` and, where applicable, `pages`. They do not wait for sealing or parsing.
3. The open file seals into a Parquet segment when adding documents would pass 64 MiB, when a crawl ends, or when a part splits. Sealing on a timer is avoided because slow crawls would produce many small segments.
4. The segment's name is the fingerprint of its capture ids in sequence order, rather than its file bytes. Two holders can therefore name the same segment despite differences in Parquet encoding.

These rules are settled in [decision 33](../decisions/033-open-files-and-segments.md). Segments remain unchanged during ordinary ingestion. Rewriting segments for removal, under new fingerprints, is **Proposed**; rewriting them during a part split is **Decided** in [decision 70](../decisions/070-part-size-and-splitting.md).

### Recovery and its limits

Each program run starts a new open file. After a stop, the store verifies complete records in earlier open files and carries them into a new file, written under a temporary name and renamed once on disk. Its name records how far it carries, so a shortened carried file is treated as damage. The old file is deleted after the replacement is ready. A failed write, including a full disk, stops further capture writes until the store is opened again. *(Decided)*

Recovery discards an incomplete final write only when no good capture follows it. Other failed checks make the store refuse to open and delete nothing. Damage to the final capture of an unfinished open file cannot be distinguished from an interrupted write: that capture can be lost even after recording was confirmed.

Checks also cannot detect a whole final segment removed externally, or an open file cut cleanly between captures. There is no separate durable capture count: maintaining one would cost a second flush per capture. Copies on other peers protect against these losses. [Decision 33](../decisions/033-open-files-and-segments.md) records these limits, the need to seal before an Arrow upgrade that changes its layout, and the test gap: SIGKILL crash tests retain the operating system's cache and do not test a power cut.

## Building and rebuilding rows

The fetching peer parses a document to find its links. Each holder independently builds its stored rows using the same fixed parsers; copying carries capture records and compressed documents, never rows. This saves bandwidth because rows can be larger than their source text. Rows depend on the document, recorded format, declared character set and address used to resolve links. Every holder that finishes the parse produces the same rows. *(Decided: [decision 11](../decisions/011-parsing-at-capture.md).)*

### Parsing isolation

Each document is parsed in a fresh process. The starting limits are 1 GiB of parse memory and 30 seconds, alongside the 24 MiB fetch limit; a network record can set other values. A crash affects that document's parse. A stopped parse contributes none of its derived rows, including links and JSON inside a page. The whole kept text remains available in `documents`, whose `parse_error` reports the outcome once its row is built. An `unparsed` document has a `documents` row without format-specific rows. *(Decided: [decision 45](../decisions/045-the-whole-text-is-always-there.md).)*

The process counts requested allocation bytes rather than everything the operating system assigns it, refuses allocations past the memory limit, and returns rows through its output. The peer stops it at the time limit and distinguishes that from a crash. This process arrangement is **Proposed**. There are no separate limits on row count, text length or tree depth: memory and time cover those costs.

The limit does not bound the peer's total memory use. The peer bounds the output it retains from the process, but the rows reconstructed from that output are not bounded. Measurements in [decision 45](../decisions/045-the-whole-text-is-always-there.md) found the peer itself using about the parse limit again for the largest results of four kinds of document. That is a measurement, not an upper bound; passing rows directly to storage remains **Open**.

A slow holder may time out where another finishes. Each keeps its own result, so a query can differ by that document. Nothing copies rows between holders or selects a holder to force agreement. Malformed input is a property of the document; a timeout, exhausted memory or crash is a property of that holder's parse.

Character decoding follows a fixed format-specific order and never guesses from bytes ([decision 44](../decisions/044-how-a-document-becomes-characters.md)). HTML builds the browser-style tree with scripting enabled; XML is strict and cannot use declarations to read files, fetch addresses or expand entities without end ([decision 47](../decisions/047-what-dom-holds.md)). The detailed rules for [links](../decisions/048-what-links-holds.md), [JSON](../decisions/049-json-rows.md) and [CSV and TSV](../decisions/050-csv-and-tsv.md) live in their decisions. JSON format proof happens in the fetcher without building rows; row building runs in the isolated process.

### Rows folders and temporary pieces

Each segment has a rows folder beside it, named by the segment and parser version, with one Parquet file for each of `documents`, `dom`, `links`, `json` and `csv`. All five files exist even if empty, so a missing file means damage. Rows follow capture order, then each table's index order. Rows are not signed: the signed capture and document are the evidence. *(Decided: [decision 57](../decisions/057-rows-beside-segments.md).)*

The rows builder runs separately from capture writes, outside the store lock, so ingestion and commands do not wait for parsing. While an open file grows, it builds immutable piece folders of up to 64 captures. Each piece belongs to one open file and becomes visible by renaming a complete temporary folder. Pieces are not flushed to disk or trusted after a stop: the store deletes them on opening and the builder recreates them.

When an open file seals, the builder merges its consecutive pieces into the segment's rows folder after checking their capture ids. An unreadable or mismatched piece ends reuse there; the remaining captures are parsed. New arrivals, missing folders and a new parser version also trigger builds. Work takes turns between new pieces and segments, so neither a fast crawl nor a rebuild blocks the other. A failed segment does not block later ones and is retried after new activity. Machine failures, such as being unable to start the parse process, leave the folder unfinished rather than becoming a document's parse error.

A rows folder is published by renaming a complete temporary folder. All parsers share one version, raised whenever any row could change, including through a library or toolchain change. A new version rebuilds all formats from kept documents without fetching again; older folders are deleted after replacement, with leftovers cleared at startup. This deliberately favours one simple version over separate versions per format ([decision 46](../decisions/046-one-parser-version.md)).

Two text columns avoid duplication. `documents.text` is decoded from the kept document when queried. In `dom`, only node 0 stores the page's text; other nodes' text is sliced from it. Keeping text at every ancestor would multiply storage with tree depth. Actual storage per page needs measurement; JSON is a particular concern because it produces roughly one row per 30 source bytes.

### What a query sees during a build

Every query takes one snapshot of segments, pieces and open files, including their lengths, and uses it for every table and worker. A newly recorded capture can appear in `captures` before its document-derived rows are ready. Rebuilding for a new parser version creates the same temporary difference. See [queries](queries.md) for how answers use these rows.

Sealing retains the open file and its pieces. Once the segment's rows folder is complete, the builder waits for every query that could still need those older files to finish, then deletes them. Reader guards cover every table and worker; the last relevant query wakes the builder, without a timer. *(Decided: [decision 57](../decisions/057-rows-beside-segments.md).)*

## Spreading a site across parts

A part is a contiguous stretch of normal-form addresses ordered by reversed ASCII host labels, then path, query, scheme and port. A site's parts cover it without gaps or overlaps. This keeps a page's history together, makes latest-version comparisons local, and lets queries for hosts and path prefixes select relevant parts. Holders keep every segment of a part; the site's shelf catalogue records those holders. [Decision 70](../decisions/070-part-size-and-splitting.md) defines the exact byte ordering and boundaries. *(Decided)*

A part splits after its sealed compressed segments pass 1 GiB, a starting network setting. Compressed bytes measure disk and transfer cost. The sealing peer chooses the address at half the uncompressed record-plus-document bytes, treating each address's history as indivisible. Each side must retain at least a quarter of the bytes; otherwise the part stays oversized.

For a split, the sealing peer seals the open file and names the exact segments and cut. The shelf's active librarian pauses new leases for the site. Participating holders need those segments and rewrite space, and run at most one split each. They rewrite locally into two parts with sequence numbers starting at 1 and segments cut at 64 MiB of documents. They cut rows folders by capture id without parsing again.

The librarian commits one catalogue swap only after two holders confirm matching new segment fingerprints, or one for a one-copy part, and lists only confirming holders. Too few confirmations before the timeout abort the split; uncommitted parts are deleted on abort or startup. Both halves initially keep the sealing peer. After the swap, old parts wait for existing queries to finish before deletion, and one half moves through normal copy-and-drop. An absent holder catches up through top-up or a local rewrite of its retained old segments.

## Copies, repair and loss

The network record sets the target number of copies per part, initially three. Crawling can proceed below that target. Eligible holders are peers whose site minimum the site meets and peers of members who requested the site ([decision 41](../decisions/041-site-minimums.md)). *(Decided: [decision 42](../decisions/042-copies.md).)*

The fetching peer keeps its capture until two peers have stored it. The sealing peer assigns its sequence number and sends it immediately to the other holders, which append in that order and seal matching segments. Only after a second holder stores it does the sealing peer confirm to the fetcher. If only the requesting member's own peer is willing, it confirms after storing the capture itself. Status reports the copy count. Leaving while holding the only copy takes the part out of the network, and the peer warns its member first.

A returning or new holder copies missing segments and asks the sealing peer for missed open-file captures. A librarian regularly tops up under-replicated parts, whether caused by loss, increased interest or changed peer offers. The routine is **Decided**; running daily and after each crawl is **Proposed**.

### Lasting and extra copies

Placement has these constraints and proposals:

- A peer receives no more data than it can compute on; each network sets the required computing per amount held. **Decided**.
- Lasting copies sit on reliable peers and are repaired when lost. Intermittent peers' extra copies speed queries and are not repaired. If no reliable peer is willing, willing peers hold the site and one seals. **Proposed**.
- One copy sits on an open peer where a willing one exists, so peers can reach the data despite their connection types. If open peers become overloaded, this rule changes. **Decided**.
- Copies span different members and, where possible, places and regions. A site held only by one member's peers is the exception. **Proposed**.
- New copies pull small pieces from all reachable holders at once, spreading transfer cost and speeding repair. Unreachable holders are skipped; data moves directly between peers ([decision 38](../decisions/038-direct-connections.md)). **Proposed**.
- Repair waits when most copies remain, because an absent holder may return, and starts at once when only one lasting copy remains. Caution against data loss is **Decided**; this rule and its waiting times need measurement and remain **Proposed**.

Redundancy cannot recover data after every copy is lost. Fetching the address again observes a new moment; it cannot recreate the earlier evidence. A peer's claim to provide storage is not checked today. Random stored-item challenges are a named possible remedy if that weakness is misused.

## Capacity and removal

Nothing is dropped to make room. When storage is full, crawling stops and the network says which resource it lacks, so members can add capacity. *(Decided: [decision 12](../decisions/012-when-full-stop.md).)*

The proposed capacity rule measures reliable peers' lasting storage, reserves space for replacement copies, refuses new crawls and pauses running ones with unfinished work kept until space returns. Spare laptop disk does not replace that capacity. For a site no reliable peer will hold, the willing holders' capacity is the limit instead. Status and `peers` expose the shortage. These details are **Proposed**.

Removal is a separate deliberate deletion, authorised by a network admin. It deletes the capture records, documents and derived rows on holders, leaving the signed removal as the trace. A returning peer checks removals before serving data. Rewritten segments get rebuilt rows folders; lifting a removal restores no deleted bytes. The [removal architecture](removal.md) owns the scope, propagation, blacklist and enforcement limits, including the inability to force deletion of copies taken outside the network. See also [decision 16](../decisions/016-removal-is-the-trace.md).
