---
id: 13
title: "SQL in, results out"
status: decided
topics: [queries]
summary: "Any read-only SQL at a command line. Work is done where the data is, answers are exact, and nothing is attached to results."
---

# 13. SQL in, results out

SQL in, results out, at a command line. Work is done where the data is, and the network sends back as little as it can. Rows can be exported in bulk, and only very large exports are refused. The tables you query are not how data is stored. Queries read the corpus and network tables; they cannot access files, the network or extensions ([queries](../architecture/queries.md)). Answers are exact, with no approximate functions. Holders do not pass rows to each other in the first version. The present is reached by joining to `pages` on `capture_id`. Coverage, verification and removals are tables to query, never attached to results. A query that cannot reach data it needs fails with an error naming the missing data. Nothing is stored back into the network.
