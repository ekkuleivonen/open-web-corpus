---
id: 27
title: "Eight corpus tables"
status: decided
topics: [queries]
summary: "hosts, pages, captures, documents, links, dom, json and csv. Helper functions are deferred."
---

# 27. Eight corpus tables

Eight corpus tables: `hosts`, `pages`, `captures`, `documents`, `links`, `dom`, `json` and `csv`. The leaf tables are keyed by capture and hold history, and `pages` points at each address's latest unflagged capture. `documents` holds the whole text of every kept capture, so nothing kept is out of reach of SQL ([decision 45](045-the-whole-text-is-always-there.md)). Helper functions are deferred. The [schema](../schema.md) has the columns.

`json` and `csv` keep their names when other formats are read into them: they name a data model, not only a file format, as `csv` already holds TSV and `json` holds the JSON inside pages ([decision 49](049-json-rows.md)).
