---
id: 58
title: "Three limits on a query"
status: decided
topics: [queries]
summary: "A query may use half of the memory its peer offers, take 2 minutes, and send 80 MiB of answer. It never spills to disk. A query that reaches a limit stops and says which, so it can be narrowed. The numbers are first guesses, to be changed once they are measured."
---

# 58. Three limits on a query

A peer puts three limits on every query it answers:

| Limit | Value |
|---|---|
| Memory | Half of the memory the peer offers with `owc peer offer`, read again for every query. A peer whose offer states no memory gets half of the machine's. |
| Time | 2 minutes, from when the query arrives to its last row |
| Answer | 80 MiB of rows sent to the one who asked |

A query that reaches a limit stops, sends no more rows, and says which limit it reached, so it can be narrowed. Cancelling a query stops it the same way.

**No spilling to disk.** A sort, grouping or join that needs more memory than the limit stops. It does not write what it holds to disk and carry on. Spilling would keep a peer's disk busy and its free space shrinking under a query nobody is watching.

**What the memory limit counts.** The memory of the query's own steps: sorts, groupings and joins. Reading the tables is not counted. Readers stream a few segments at a time, but their allocations are outside this limit.

**Why 80 MiB.** It is the most one frame on the control socket may carry, so one row as big as a frame can still be sent. That is the whole text of the largest kept document: 24 MiB fetched (decision 45), up to three times that once it is turned into characters.

**The numbers are guesses.** They bound query work but were not chosen from measurements. The memory limit does not cover the peer's total memory use. They change once real queries show where they should be, and in a network they can come from the network record, as the limits on a parse do.
