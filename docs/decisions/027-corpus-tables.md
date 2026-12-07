---
id: 27
title: "Eight corpus tables"
status: decided
topics: [queries]
summary: "hosts, pages, captures, links, dom, json, csv and unparsed. Helper functions are deferred."
---

# 27. Eight corpus tables

Eight corpus tables: `hosts`, `pages`, `captures`, `links`, `dom`, `json`, `csv` and `unparsed`. The leaf tables are keyed by capture and hold history, and `pages` points at each address's latest complete capture. `unparsed` holds the text of every kept capture that no parser reads, so nothing kept is out of reach of SQL. Helper functions are deferred. The [schema](../schema.md) has the columns.

`json` and `csv` keep their names when other formats are read into them: they name a data model, not only a file format, as `csv` already holds TSV.
