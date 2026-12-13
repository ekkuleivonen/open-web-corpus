---
topic: storage
summary: "Capture records and documents, open files and segments, rows, recovery, and running full, on one peer."
decisions: [8, 11, 12, 29, 31, 33, 34, 44, 45, 46, 47, 48, 49, 50, 57, 59, 81, 82]
---

# Storage

Storage keeps the evidence of each fetch and builds queryable rows from it, on one peer. The [copy and repair design](#keeping-copies) is planned. This page describes the design; **Decided**, **Proposed** and **Open** mark how settled a choice is, not whether it is implemented.

## Evidence and derived data

A capture is one fetch of one address at one moment, including a failed fetch. Its signed capture record describes the request, response, observing peer and time. A document is the response body after compression is undone, before character decoding. Its fingerprint covers exactly those bytes. The store keeps the signed encoding and signature unchanged, with the document when one was kept. The part and sequence number sit beside the record, so where a capture is filed does not change its identity. *(Decided: [capture identity and encoding](../decisions/034-signed-captures.md), [filing captures](../decisions/033-open-files-and-segments.md).)*

Rows are derived data. The peer builds them from its documents and capture records, under one parser version. They can be rebuilt without another fetch. The [schema](../schema.md) defines the tables and columns.

| Kept object | Purpose | If it is lost |
|---|---|---|
| Capture record, signature and document | Evidence of the fetch | Lost. Fetching again observes a new moment and cannot recreate it |
| Rows folder | A segment's rows for one parser version | Rebuild from the segment |
| Piece folder | Finished rows for a small run of captures in an open file | Rebuild from the open file or segment |

### What a fetch keeps

Only text bodies are kept. The whole decompressed body is checked for the control bytes listed in [decision 29](../decisions/029-text-and-format.md); the declared media type does not decide whether it is text. An empty body passes. A binary body leaves a capture with `not_text`, its media type and size, but no document. A document over the fetch limit likewise leaves a capture with `document_too_large` and no document. The starting limit is 24 MiB. *(Decided)*

A stray control byte rejects an otherwise textual body, and UTF-16 is rejected because it uses zero bytes. Format detection is a separate step: proven bytes take precedence, with the HTML exception, then supported media types, then CSV or TSV filename hints under the permitted media types, then `unparsed`. [Decision 29](../decisions/029-text-and-format.md) owns that order and its accepted misclassifications. A format is recorded at capture, because the fetching peer also needs it to find links; an HTML page served as `text/plain` can still lead the crawl onward.

A kept error page or bot blocker's page remains exactly what the server served. The fetch records at most one failure flag; the flagger evaluates additional flags when a capture is read, so improved rules judge old captures again. A flag alone does not discard a kept document. See [decision 59](../decisions/059-the-flagger.md). A redirect is an unflagged capture of its own address; the crawl follows its target separately, and an address whose latest capture is a redirect is not a page ([decision 31](../decisions/031-redirects.md)).

Observation time comes from the fetching peer's clock. A peer whose operating system reports an unsynchronised clock does not crawl.

## From an open file to a segment

Every capture of a site is filed in the site's part. Within a part, captures have sequence numbers from 1 without gaps, and sequence order determines segment boundaries. *(Decided)*

1. The peer appends the capture to its part's open file, in Arrow streaming format, and flushes it to disk. Only then does it count as recorded.
2. Queries can read it immediately in `captures` and, where applicable, `pages`. They do not wait for sealing or parsing.
3. The open file seals into a Parquet segment when adding documents would pass 64 MiB, or when a crawl ends. Sealing on a timer is avoided because slow crawls would produce many small segments.
4. The segment's name is the fingerprint of its capture ids in sequence order, rather than its file bytes, so the same captures give the same name however Parquet encodes them.

These rules are settled in [decision 33](../decisions/033-open-files-and-segments.md). Segments remain unchanged during ordinary ingestion. Rewriting segments for removal, under new fingerprints, is **Proposed**.

### Recovery and its limits

Each program run starts a new open file. After a stop, the store verifies complete records in earlier open files and carries them into a new file, written under a temporary name and renamed once on disk. Its name records how far it carries, so a shortened carried file is treated as damage. The old file is deleted after the replacement is ready. A failed write, including a full disk, stops further capture writes until the store is opened again. *(Decided)*

Recovery discards an incomplete final write only when no good capture follows it. Other failed checks make the store refuse to open and delete nothing. Damage to the final capture of an unfinished open file cannot be distinguished from an interrupted write: that capture can be lost even after recording was confirmed.

Checks also cannot detect a whole final segment removed externally, or an open file cut cleanly between captures. There is no separate durable capture count: maintaining one would cost a second flush per capture. On one peer nothing protects against these losses; copies on other peers are a [requirement of the network](../network/requirements.md#keeping-captures). [Decision 33](../decisions/033-open-files-and-segments.md) records these limits, the need to seal before an Arrow upgrade that changes its layout, and the test gap: SIGKILL crash tests retain the operating system's cache and do not test a power cut.

## Building and rebuilding rows

The peer parses a document to find its links, and builds its stored rows with the same fixed parsers. Rows depend on the document, recorded format, declared character set and address used to resolve links, so every parse that finishes produces the same rows. Rows are never the evidence, and can always be built again from the documents. *(Decided: [decision 11](../decisions/011-parsing-at-capture.md).)*

### Parsing isolation

Each document is parsed in a fresh process. The starting limits are 1 GiB of parse memory and 30 seconds, alongside the 24 MiB fetch limit. A crash affects that document's parse. A stopped parse contributes none of its derived rows, including links and JSON inside a page. The whole kept text remains available in `documents`, whose `parse_error` reports the outcome once its row is built. An `unparsed` document has a `documents` row without format-specific rows. *(Decided: [decision 45](../decisions/045-the-whole-text-is-always-there.md).)*

The process counts requested allocation bytes rather than everything the operating system assigns it, refuses allocations past the memory limit, and returns rows through its output. The peer stops it at the time limit and distinguishes that from a crash. This process arrangement is **Proposed**. There are no separate limits on row count, text length or tree depth: memory and time cover those costs.

The limit does not bound the peer's total memory use. The peer bounds the output it retains from the process, but the rows reconstructed from that output are not bounded. Measurements in [decision 45](../decisions/045-the-whole-text-is-always-there.md) found the peer itself using about the parse limit again for the largest results of four kinds of document. That is a measurement, not an upper bound; passing rows directly to storage remains **Open**.

Malformed input is a property of the document; a timeout, exhausted memory or crash is a property of that parse, so a slower machine can time out where a faster one finishes.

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

## Running full

Nothing is dropped to make room. When storage is full, crawling stops and the peer says which resource it lacks, so its member can add capacity. *(Decided: [decision 12](../decisions/012-when-full-stop.md).)*

## Keeping copies

**Planned.** Start with a crawl made on one peer. Copy its evidence so another member can read and verify it with the original peer switched off. Neither a shared crawl nor distributed SQL is needed. [The protection rules](../network/requirements.md#keeping-captures) apply to new and existing captures.

**Proposed.** Keep one store on each peer. Use ordinary Iroh streams to copy missing captures in bounded batches, including captures not yet sealed. Send the signed record and signature, and the document if any. Never copy rows or require identical Parquet bytes.

1. Link the signed record’s crawl id to the network and signed crawl request. Check the fetching peer’s grant for that work and the receiving peer’s site minimum. A capture signature alone does not establish membership or permission to insert data.
2. Check the record’s one encoding, SHA-256 capture id, strict signature over the label and record, and the document against its signed fingerprint, including whether a document should exist. Verify from the bytes, not the sender’s identity. Keep the original signature; the local write path for **new fetches** would put the receiving peer’s id on the record and sign it again.
3. Reject removed data. File a verified copy once, flush it before acknowledging it and build rows locally. Retrying after a lost acknowledgement must not add a capture. On restart reconcile acknowledged holdings with verified files. A missing file is a shortfall, not a smaller corpus.

### What the network can account for

Keep an **inventory** independent of which holders answer now. Start with a versioned list of sites and, per site, the ordered capture ids in each part, including an open file’s published prefix. Reuse segment fingerprints for sealed runs. Keep the list and changes on independent peers so losing a holder does not erase the evidence that data is missing. Track confirmed holdings separately from the set of captures. One peer is both writer and holder when alone.

Use the [peer factsheets](networking.md#what-a-peer-can-observe) and offers to choose willing holders, keeping an address’s history together. Aim for different members’ peers. Count peers, not files. Report the owner’s target (initially three), verified copies, shortfall and what is readable now. With two willing peers, one copy is not safe. Three sleeping holders can mean three copies and no readable copy. Warn before a member takes away the only copy.

Repair from a surviving verified copy when a holder is lost or capacity returns. A lower target may release surplus copies once the remaining copies are confirmed. It is not permission to discard history. If all copies are gone, report the loss. A revisit makes a different capture. Only [removal](removal.md) deliberately takes captures out of the inventory.

**Open for storage:** how to publish a complete inventory revision, including a new site, without a permanent publisher. Distinguish local recording from publication. A capture waiting to be published must remain visible as pending, not be reported as shared. Prove that an interrupted publication cannot leave a supposedly complete revision with a missing site or gap. Also settle how to order concurrent additions, confirm continuing holdings and choose replacements. The [query plan](queries.md#one-answer-from-many-peers) needs this evidence, not a list of peers that replied.
