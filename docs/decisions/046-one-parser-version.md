---
id: 46
title: "One parser version"
status: decided
topics: [storage]
summary: "All the parsers share one version number. It is raised whenever any row of any document would come out different, and it is kept once with each set of rows."
---

# 46. One parser version

The parsers for all formats share one version number.

It is raised whenever any row of any document would come out different: a change to a rule, to the shape of a table, or to a library the parsers are built on, since a newer library can read the same page differently.

The number is kept once with each set of rows, not in every row, and it is not a column of the tables. The limits the rows were built under are kept beside it, since a network record can set other limits than the program's ([decision 45](045-the-whole-text-is-always-there.md)), and the same parsers give other rows under them.

**How a missed change is caught.** A fingerprint of the rows of every saved response is kept in the repository. A change that alters any of them fails the tests until the version is raised and the fingerprints are replaced. The versions of everything the parsers are built on are kept beside the number and checked the same way, because the saved responses cannot show every difference a new library makes. That means every library the parsers pull in, at the exact version the lock file resolves it to, and the Rust toolchain, whose own tables say which characters are whitespace.

One number for every format means that a change to one parser rebuilds the rows of all. That is accepted: one number is simpler to reason about, and rows are rebuilt from the kept text without fetching anything.
