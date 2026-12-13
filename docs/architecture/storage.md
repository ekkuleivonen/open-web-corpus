---
topic: storage
summary: "How one peer stores evidence and builds rows, and how another can keep a verifiable copy."
decisions: [8, 11, 12, 29, 31, 33, 34, 44, 45, 46, 47, 48, 49, 50, 57, 59, 81, 82]
---

# Storage

Ask for a page again and compare it with the version kept last year. On one peer, query [`captures` and `documents`](../schema.md#how-the-corpus-tables-fit-together) for the history. Losing that disk can lose the only evidence of what the page used to say. [Copies and repair](#keeping-copies) are planned.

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

## Where to keep history

**Planned.** Putting different sites on different disks increases capacity. Putting the same evidence on more than one disk protects it. Placing copies on computers that sleep at different times can keep it readable. Three copies in one house might all become unreachable at once.

Keeping an address’s history together lets a holder compare versions without sending all of them to the person asking. Other copies can serve simultaneous readers or supply a repair. A placement that saves five minutes per query may cost hours of copying. A sole surviving copy may justify a [relayed transfer](../network/iroh.md#keep-a-large-transfer-off-a-relay) that an optional extra copy would not.

**Open — [which placement helps?](https://github.com/ekkuleivonen/open-web-corpus/discussions/256)** At a fixed copy target, compare the distinct history that fits as disks are added. Include rows, temporary files and time spent short of the target. Then hold the input and disk budgets fixed and vary placement. Compare availability during overlapping absences, repair bytes and delay, and bytes moved to answer the same history query. Preserve the ability to read [split histories](queries.md#one-answer-from-many-peers).

## Keeping copies

**Planned.** The laptop wakes and asks the home computer for the [crawl it accepted](crawling.md#let-the-laptop-sleep). First prove the laptop can read a copy with the home computer switched off. Then protect [old and new captures](../network/requirements.md#keeping-captures) even as peers come and go.

**Proposed.** Start with one store per peer. Ask for the capture ids for that crawl, including any still in open files. Request missing evidence on a bounded Iroh stream. Distinguish progress from a complete list: require an explicit end for the named crawl and verify every expected id before reporting a complete copy.

1. Check [permission](networking.md#permission-to-do-work), the signed crawl request, its link to the capture, the site and [available space](peers.md#sharing-capacity). A third peer may supply the bytes. Its identity is not the original signer’s. Between members, check grants and site minimums. Admission of **new** evidence must not depend on a fetch time a revoked peer can backdate.
2. Reuse the [store’s checks](../../crates/store/src/store.rs) on the original record, signature and document, if any. Check one encoding, the SHA-256 capture id, the labelled signature and the presence and fingerprint of the document. Do not use the local fetch write path unchanged: it replaces the peer id and signs again.
3. Reject removed data. File the verified evidence once, flush before confirming and build rows locally. After a lost reply, check what the recipient actually holds. A restart must not turn a partial transfer into a copy. Track by capture id, not by document fingerprint, local sequence number or Parquet bytes.

**Where Blobs might help.** A cut near the end of a large document can cost another whole transfer. Compare restarting that capture with [Blobs’ verified range requests](../network/iroh.md#move-evidence) before writing any range protocol. A segment alone misses open files, and two holders can encode the same records differently. Try a stable transfer of the signed record and document before changing the local format. Resume from another holder only for identical bytes. Include the cost of serving those bytes or storing an extra copy, and apply the same limits and removals. Measure bytes resent, peak and retained space, time and whether a forbidden read is possible. A verified blob is not a verified capture.

**Experiment, not run.** Copy a kept document and a capture without one. Try changed bytes, the wrong signature, an interrupted transfer and a lost confirmation. Restart, retry and disconnect the fetching peer. Check the original signatures offline and compare the ids and locally queried text with the original. No altered, missing or duplicate evidence may pass.

### What the network can account for

The [inventory](../glossary.md#inventory) says which captures exist. Holdings say which peers have verified copies. Reachability says which of those peers can serve them now. Never rebuild the first list from the peers that happened to answer.

**Proposed.** Keep the inventory independently of the copies. Try immutable signed batches of capture ids by fetching peer and site, each naming the previous batch. This lets two peers publish for the same site without assigning a shared sequence number to every fetch. Use local sequence numbers only for filing. Compare [Docs reconciliation](../network/iroh.md#tell-interested-peers-or-catch-up-later) with asking each peer for just the batches missing since last contact. Check missed updates, conflicting histories, disk and traffic. Neither the largest sequence number nor a completed sync proves everyone’s latest publication was seen.

Ask eligible peers to keep copies. Prefer keeping an address’s history together and using different members’ computers. Compare asking available peers directly with choosing from [evidence of availability](networking.md#what-a-peer-can-observe). Report the target (initially three), confirmed copies, shortfall and readability separately. With two willing peers, one copy is not safe. Three sleeping holders can mean three copies and none readable.

Recheck holdings against verified files after restart. Repair from surviving copies when a holder is lost, capacity returns or the target rises. A lower target can release surplus copies only after confirming what remains. Warn before leaving with the only copy. Report total loss: fetching again would observe a different moment. Only [removal](removal.md) deliberately takes captures out of the inventory.

**Open.** What establishes a complete revision for [SQL](queries.md#one-answer-from-many-peers), including a new publisher or site, without a permanent publisher? Distinguish local, pending publication from shared evidence. A peer can see batches 1 to 4 and have no hint that batch 5 introduced a site while it was away. A writer restored from an older disk can sign two different continuations of the same history. Do not silently choose the longer one. Settle how to detect gaps, reconcile divergent histories, apply removals and confirm continuing holdings before relying on this design.

**Experiment, not run.** Give a third peer the inventory but no documents. Take the fetcher offline and remove the last segment from the other holder, a loss the [local store can miss](#recovery-and-its-limits). The third peer must still name the unreadable captures. Reconnect the fetcher and repair exactly once. Repeat with a conflicting publication after rollback: exposing an incomplete revision as complete fails the test.
