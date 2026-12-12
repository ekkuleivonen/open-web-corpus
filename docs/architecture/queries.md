---
topic: queries
summary: "The tables, SQL on one peer, and the limits on a query."
decisions: [13, 19, 27, 31, 45, 49, 53, 56, 57, 58, 59]
---

# Queries

How a peer answers SQL over what it holds. Queries across many peers are a [requirement of the network](../network/requirements.md#queries) still to be designed.

## Asking a question

The eight corpus tables work on one peer. The [schema](../schema.md) defines their columns and gives SQL for coverage, freshness and provenance. **Decided**, **Proposed** and **Open** mark design choices, not availability.

Queries are read-only SQL. They return only the requested rows; coverage, provenance and removals are separate questions, with no attachments to an answer. Zero rows says what the corpus contains, not what exists on the web. *(Decided)*

## Reading the local corpus

The SQL engine uses DataFusion. Each query takes one snapshot of segments, piece folders and open-file lengths. Captures written after that snapshot appear in a later query. Reader guards keep files alive until every table and worker that might read them has finished, so sealing an open file cannot remove a query's input underneath it.

`captures` reads signed capture records. `pages` and `hosts` are SQL views, worked out when asked. Parsed tables stream from rows folders and piece folders, a few sources at a time. `documents` pairs those rows with kept bytes, reading each source once when `text` is requested. `dom` cuts each node's text from the page's text as it reads it. Building rows runs outside the store lock; a newly written capture can therefore appear in `captures` before its parsed rows appear.

**What is kept, and what is worked out.** A peer keeps what was observed: the signed capture record and the document. A column that can be worked out from them, such as `host`, `path` or `flags`, is worked out when it is read, so changing a column changes no file. A column kept for speed is a copy that can be thrown away and built again from the records, marked with a version as parser rows are. *(Proposed)*

`documents`, `links`, `dom`, `json` and `csv` are keyed by capture and hold history for kept documents. A query about the present joins them to `pages`, and a query about history joins them to `captures`.

The [flagger](../decisions/059-the-flagger.md) checks captures when read. `pages` excludes flagged responses such as recognised login walls and bot challenges.

## Limits and failures

A peer applies three limits to every query it answers ([decision 58](../decisions/058-query-limits.md)). *(Decided)*

| Limit | What it counts | What to try after failure |
|---|---|---|
| Half the memory the peer may use | Query operations such as sorts, joins and grouping; table-reading memory is outside this budget. | Filter earlier or reduce the groups or join inputs. |
| 2 minutes | From arrival of the query through its last row | Narrow the query. |
| 80 MiB | The encoded rows sent to the asker, across all answer frames | Select fewer columns, aggregate or export a narrower selection. |

A query stops and reports the limit it reached. It never spills to disk. Cancellation stops it too. Rows stream to the caller, so earlier rows may already have arrived when a later limit or read error occurs; an error means the answer is incomplete. The 80 MiB budget counts encoded rows, not the size of a CSV or JSON export. Control-frame size is checked separately, including column names and framing: one oversized row can fail that check.

Queries can read the registered tables only, with no access to files, the network or extensions. Nothing is written back. Parser failures are different from query failures: a kept document remains available through `documents`, with `parse_error` explaining missing parsed rows. Resource-related parse failures can differ between machines; see the [schema](../schema.md#documents).

## Deferred work

Helper functions for visible text, CSS selectors, HTML tables, capture comparisons and search are deferred; see the [schema](../schema.md#not-in-the-first-version). *(Decided)*
