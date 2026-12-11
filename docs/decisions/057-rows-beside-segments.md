---
id: 57
title: "Rows are kept beside each segment"
status: decided
topics: [storage, queries]
summary: "Each holder parses a segment's documents once and keeps the rows in a rows folder beside it, one Parquet file per table, named by the segment and the parser version. It is built as each capture is written to the open file, or when a segment arrives, and again when the parser version changes. It is never copied."
---

# 57. Rows are kept beside each segment

A segment holds capture records and documents, and nothing a parser made. The rows of `documents`, `dom`, `links`, `json` and `csv` are built by each holder from the documents it holds (decision 11), and kept in a **rows folder** beside the segment they came from.

**Why.** Working the rows out when a query asks would parse every document the query touches, each in a process of its own under the limits of decision 45. A peer's share of the corpus can hold millions of captures and over a hundred gigabytes of text once it is decompressed, so a query over it would take hours. Parsing once, when the segment is there, makes a query read only the columns it names.

**What is in it.** One Parquet file for each of the five tables, whatever the formats of the documents. A format decides only which tables a capture has rows in: an HTML page has rows in `documents`, `dom`, `links` and `json`, a JSON response in `documents` and `json`, a CSV in `documents` and `csv`. All five files are written, even when one has no rows, so a missing file always means damage. Rows are in the order of the captures in the segment, then in the order of the table's own index. The columns are those of the [schema](../schema.md), with `capture_id` as lowercase hex text, except for `documents.text`. That is not kept: it is the document turned into characters by decision 44, which is fast, and keeping it would keep every document twice.

`dom.text` is kept for node 0 alone, the page's text. Every other node's `text` is cut from it by `text_start` and `text_end` (decision 47) when a query reads it. Keeping it for every node would repeat the text once for every element around it, and since neither text nor depth is limited (decision 45), a page of a few megabytes nested a thousand deep would make gigabytes of rows.

**Its name.** `rows-v<parser version>-` followed by the segment's name without `segment-` and `.parquet`. So the name says which segment it belongs to and which parser version made it.

**When it is built.** By one task of the peer's own, so that writing a capture, the crawls and the peer's commands never wait for a parse. It builds a capture's rows as the capture is written to an open file and keeps them beside it, so when the open file seals they become the segment's rows folder (decision 33). It builds them again when the parser version changes or the store opens again. It also builds the rows folder of every segment that has none for the current parser version: those it finds when the peer starts, which covers a stop in the middle of a build and a new parser version, and each segment as it arrives from another holder. A failure of the machine, such as a parse program that cannot be started, is not a fact about a document: the folder is left unfinished and built again later. A folder is written under a temporary name and renamed when it is complete, as a segment is. A rows folder of an older parser version is deleted once the new one is complete, and any left over is deleted when the peer starts. When a removal rewrites a segment, its rows folder is built again.

**What a query sees.** A capture is in `captures` and `pages` once it is written to an open file (decision 33). It is in the five tables built from documents once its rows for the current parser version are built. So for a moment after a capture is written, or while a new parser version is being built, a capture can be in `captures` and not yet in `links`.

**Not copied, not signed.** Copies carry only the segment (decision 11). Every holder that finishes a parse builds the same rows from the same segment (decision 46), so there is nothing to sign: the segment is the evidence. A holder whose parse is stopped where another's finishes has different rows for that capture, which decision 45 leaves open for the network stages.
