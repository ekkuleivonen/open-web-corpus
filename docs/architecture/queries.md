---
topic: queries
summary: "SQL on one peer, query limits and one exact answer across peers."
decisions: [13, 19, 27, 31, 45, 49, 53, 56, 57, 58, 59, 81, 82]
---

# Queries

Use [`owc sql`](cli.md#daily-commands) or the [desktop app](gui.md#start-page-and-workspace) to ask a new question of pages already collected. You can compare terms over time without asking the website again. One peer answers over its own store. [An answer across peers](#one-answer-from-many-peers) is planned.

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
| Half of the machine's memory | Query operations such as sorts, joins and grouping; table-reading memory is outside this budget. | Filter earlier or reduce the groups or join inputs. |
| 2 minutes | From arrival of the query through its last row | Narrow the query. |
| 80 MiB | The encoded rows sent to the asker, across all answer frames | Select fewer columns, aggregate or export a narrower selection. |

A query stops and reports the limit it reached. It never spills to disk. Cancellation stops it too. Rows stream to the caller, so earlier rows may already have arrived when a later limit or read error occurs; an error means the answer is incomplete. The 80 MiB budget counts encoded rows, not the size of a CSV or JSON export. Control-frame size is checked separately, including column names and framing: one oversized row can fail that check.

Queries can read the registered tables only, with no access to files, the network or extensions. Nothing is written back. Parser failures are different from query failures: a kept document remains available through `documents`, with `parse_error` explaining missing parsed rows. Resource-related parse failures can differ between machines; see the [schema](../schema.md#documents).

## Which questions can more computers answer?

**Planned.** Sharing data and computation can reduce bytes transferred, shorten a query or let it finish when no single peer has enough memory. Measure these separately. Run the same SQL against the same visible rows. Try a selective filter, a count, and a join that produces many intermediate rows. Measure time, bytes between peers and peak memory at each holder **and** the asker.

Count distinct link destinations per source site with each site’s links on one holder. Each holder can return counts. Now count distinct destinations across all sites. Two sites can link to the same address. Adding their counts is wrong. Bringing every destination to the asker can exhaust its memory even though the answer is one number.

**Open — [which questions need more than one computer?](https://github.com/ekkuleivonen/open-web-corpus/discussions/257)** Try both evenly divided data and a large site that dominates the work. Check a known answer independently when one peer hits a limit. If combining the results is the limiting step, report it. The first way we divide the work must not define which SQL people can ask.

## More than one investigation

**Proposed.** Send different queries to different holders of the same inputs. Measure completed answers per minute and how long people wait, including a slow holder. This can help several people even if a single query runs no faster. A second question about existing captures needs no new crawl.

**Open — [reusing computation](https://github.com/ekkuleivonen/open-web-corpus/discussions/258).** Could an index of words in the terms save scans across unrelated questions? Compare building one locally with transferring and checking it. Include updates, removal, version changes and space. Never skip an input on the strength of an unchecked or stale index. Sharing cached results would raise separate questions of privacy and matching snapshots. Under the current design, holders build their own rows, SQL writes nothing back and the [diary](peers.md#the-diary) excludes queries.

## One answer from many peers

**Planned.** Return the same answer as one peer reading the same corpus snapshot, or fail and name what could not be read. Exactness includes zero matches. A million captures copied three times still contribute one million rows to `captures`. Two genuinely different captures with identical text still contribute two. *(Decided: [13](../decisions/013-sql-in-results-out.md).)*

Suppose a laptop asks how many pages two computers hold. Both have the same old capture of a page. Only one has a newer unflagged redirect from that address. Even taking the union of the two local `pages` views gives the wrong answer: the [view](../../crates/query/src/pages.sql) should exclude the page altogether.

**Proposed.** Plan once on the asking peer with the [existing DataFusion engine](../../crates/query/src/lib.rs). Try running the part of the plan that needs only one holder’s data there. Send a description of the work and the ids of the required inputs. Return bounded Arrow batches over an Iroh stream. Where a calculation needs several holders, read the required columns and finish it on the asking peer. The holder accepts only permitted operations on named corpus inputs, not arbitrary executable plans. Iroh dispatches the connection; it does not choose or check the inputs.

1. **Check access and scope.** Check [permission](networking.md#permission-to-do-work) and, between members, the [minimum offer](../decisions/006-shared-by-default.md). Use one complete [inventory revision](storage.md#what-the-network-can-account-for). Omit sites only when the plan proves they cannot contribute. A filter on a link’s destination need not narrow the sites it came from. If the inventory itself is incomplete, fail even if every known holder answers.
2. **Fix one corpus snapshot.** Pin the included capture ids, removals, table definitions, parser and flagger versions, and the visible derived rows and parse outcomes. A pending build is not a failed parse. Local guards keep each input alive. Do not let a later build, seal, move or retry change any table’s inputs. Cancel on a relevant removal.
3. **Assign each input once.** Select one holder with the required inputs for each part. If no single holder has the whole part, divide it into disjoint sets of capture ids and combine the history of each address before choosing its current page. Require each holder to confirm the exact inputs, including open-file prefixes. Send only its share of the work and, between members, the asking member’s identity. Holders enforce permissions and query limits too. Compute `pages` over the address’s full included history before counting pages in `hosts`; summing segment page counts is wrong.
4. **Combine exactly.** Push down projections, filters and safe partial aggregates. For `SELECT count(*) FROM captures`, add one count per disjoint input. For a cross-site join, bring the necessary columns to the asking peer and finish the join there. Do not add distinct counts or apply a global limit independently at each holder. Holders do not exchange rows with each other.
5. **Finish or fail.** Require explicit confirmation of completion for every required input, even an empty one. The stream can end cleanly between batches. Match the completion to the assigned inputs and received row count. Restart an unfinished contribution on a matching copy only if the earlier contribution can be discarded completely. If the caller has not received any rows, the asking peer can instead restart the whole query against that snapshot. Otherwise fail. Never append a retried stream to a partial one. Name missing parts or incompatible rows. Cancellation or an exhausted limit must also fail the query. Preserve the control protocol’s final completion check.

**What to compare, before using the network.** Split the [saved query examples](../../crates/query/tests/answers.rs) by site on one machine. Try encoding and reading back DataFusion plan fragments, including the [functions used by `hosts`](../../crates/query/src/hosts.sql). Check the same answers as on the whole store and count rows moved. Compare with requesting scans and partial counts directly. Fragments can save traffic on joins but must be validated and work across supported versions. Check [datafusion-distributed](../network/iroh.md#execute-a-query) before building a scheduler. Do not restrict SQL to what can run on a holder.

**Open.** How cheaply can holders identify the same visible rows, including gaps and machine-dependent parse outcomes? One parser version is not enough. A changed suffix list can even put the same address in different sites: [`captures` reads the filed site](../../crates/query/src/captures.rs), while `hosts` computes it. Check the whole history is present before computing either view locally. How should we bound intermediate results separately from the answer? Exact computation does not prove an answering member was honest.

**Experiment, not run.** On the laptop, compare a count, `pages`, a cross-site join and a query with no matches against one peer with the same snapshot. Include the split history above. Cut a reply after a complete batch but before confirmation. Try a matching copy, then one where parsing timed out instead of finishing. Require the reference result exactly once or an explicit failure naming the unavailable input. A count over disjoint inputs should transfer counts, not all the rows.

## Deferred work

Helper functions for visible text, CSS selectors, HTML tables, capture comparisons and search are deferred; see the [schema](../schema.md#not-in-the-first-version). *(Decided)*
