---
id: 27
title: "Seven corpus tables"
status: decided
topics: [queries]
summary: "hosts, pages, captures, links, dom, json and csv. Helper functions are deferred."
---

# 27. Seven corpus tables

Seven corpus tables: `hosts`, `pages`, `captures`, `links`, `dom`, `json` and `csv`. The leaf tables are keyed by capture and hold history, and `pages` points at each address's latest complete capture. Helper functions are deferred. The [schema](../schema.md) has the columns.
