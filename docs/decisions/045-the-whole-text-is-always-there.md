---
id: 45
title: "The whole text of every kept capture is in documents"
status: decided
topics: [queries, storage]
summary: "documents has one row per kept capture, with its whole text. What a parser makes of it is extra. A peer limits a document's size, and the memory and time of its parse; a document whose parse is stopped, or that cannot be read, has no rows, and says why."
---

# 45. The whole text of every kept capture is in `documents`

`documents` has one row for every capture whose text was kept, with the whole text, whatever its format. So the text of anything kept can always be reached with SQL.

The rows a parser makes are extra: `dom` and `links` for HTML and XML, `json` for JSON and for the JSON inside pages, `csv` for CSV and TSV. A capture whose format is `unparsed` has only its `documents` row.

**Three limits.** A peer puts three limits on one document, so that no document can fill it or stall it:

| Limit | Until a network record sets another |
|---|---|
| How big a document it fetches | 24 MiB |
| How much memory one parse may use | 1 GiB |
| How long one parse may take | 30 seconds |

Nothing else is limited: not rows, not text, not how deep a tree goes. Limits of that kind stand in for memory and time, and every hostile document we found needed one more of them. Measuring the two real things covers such documents, the ones nobody has built yet included.

**Each document is parsed in a process of its own.** The peer stops that process when its time or its memory is used up, wherever the parser is in its work. A parser that crashes takes only its own document with it.

**When a document has no rows.** A parse that is stopped gives no rows: not the first part of them, none. `links` and the JSON in a page's scripts come from the same parse as `dom`, so a page has all of its rows or none. The document keeps its text in `documents`, and `parse_error` there says why it has no rows:

| `parse_error` | What happened |
|---|---|
| `parse_timed_out` | The parse was stopped at the time limit |
| `parse_memory_exceeded` | The parse was stopped at the memory limit |
| `parse_crashed` | The parser failed, which is a fault of ours to find |
| `document_malformed` | The parser read it and cannot make rows of it: XML that is not well formed, or CSV with broken quoting |

A document over the fetch limit is not kept at all, so it has no row in `documents`. Its capture says why, with the flag `document_too_large`.

**Where the numbers come from.** The smallest peer we plan for has 1 processor and 2 GiB of memory, and one parse may have half of that. We went looking for the largest real documents on the web and measured 192 of them. All 178 that are at most 24 MiB parse in at most 542 MiB, and in at most 0.6 seconds on a fast processor. What 24 MiB leaves out is whole law codes, the largest single-page specifications and package indexes, and large data files. Four of the documents that fit, chosen to mark these edges, are kept as saved responses in [batch 002](../../testdata/README.md#batch-002), so the tests parse them under the limits every time.

**If real documents hit a limit.** The limits are settings of a network, so a network can raise them, and what it asks of a peer with them. If memory is what runs out, and not time, the parsers can also be made to write rows out in batches as they go, which costs less memory.

**Looked at, and dropped.** Handing a heavy document to a peer with more memory, and counting what a document would need before parsing it. Both add rules that the three limits make unnecessary.

**Holders may differ on a document at the edge, and we say so.** Time depends on the machine, so a fast peer may finish a document that a slow peer stops. The two then hold the same text, one with rows and one with `parse_timed_out`, and a query answered by one can differ from a query answered by the other by that document. Each holder keeps what it managed. Nothing is copied between holders to make them agree, and nothing picks which holder answers. Real documents come nowhere near the limit, so only a document built for it sits at the edge, and it costs one document's rows, not a peer's safety.

`document_malformed` is the same on every holder: it depends only on the document. `parse_timed_out`, `parse_memory_exceeded` and `parse_crashed` are facts about the peer that parsed it.

**Left open.**

- The memory limit covers the parse process. The peer reads the rows back and holds them as well. What it keeps of the process's output is bounded by the limit; the rows it builds from that output are not. For the largest results of four kinds of document that fit a limit, we measured the peer itself using about the limit again. That is a measurement, not a bound. So one parse can cost a peer twice the limit or more, until rows go from the parse process to where they are stored without passing whole through the peer.

**It costs no storage.** The store keeps every document. The `text` column is that document turned into characters by the rule for its format ([decision 44](044-how-a-document-becomes-characters.md)). The parsers start from the same characters. What they build can differ: where the text of a page has `&amp;`, `dom` has `&`.

This replaces the `unparsed` table, which held the text only of captures that no parser read. The format `unparsed` keeps its name.
