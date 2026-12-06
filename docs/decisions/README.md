# Open Web Corpus: Decisions

*The choices that are settled, one small file each. The [architecture](../architecture.md) marks them as Decided where they apply. Open questions are in the project's discussions.*

Find the decisions that matter to your task below and open only those. Each file starts with front matter: its number, title, status, topics and a one-line summary.

**The project**

- [1. What Open Web Corpus is](001-what-it-is.md)
- [18. Accepted weaknesses](018-accepted-weaknesses.md)
- [21. Success is adoption](021-success-is-adoption.md)
- [22. The project](022-the-project.md)
- [23. No AI in the tables, the corpus or the votes](023-no-ai.md)

**Scope**

- [2. Scope: the public web, as text](002-scope.md)

**The network**

- [3. One product: the network](003-one-product-the-network.md)
- [4. In or out](004-in-or-out.md)
- [5. Configuration is found by running a network](005-configuration.md)
- [6. Shared by default](006-shared-by-default.md)
- [14. How peers connect is benchmarked first](014-connecting-peers.md)
- [20. The main network is the default](020-main-network.md)
- [24. Fetch when needed](024-fetch-when-needed.md)
- [25. Two kinds of peer](025-two-kinds-of-peer.md)

**Crawling**

- [7. No request budget yet](007-no-request-budget.md)
- [8. The site is the unit](008-the-site-is-the-unit.md)
- [9. A request is the one way in](009-requests.md)
- [10. Two rate limits](010-two-rate-limits.md)
- [26. Bookkeepers need a quorum](026-bookkeeper-quorum.md)

**Storing**

- [11. Parsing happens at capture](011-parsing-at-capture.md)
- [12. When full, stop](012-when-full-stop.md)

**Querying**

- [13. SQL in, results out](013-sql-in-results-out.md)
- [19. No judgment of use](019-no-judgment-of-use.md)
- [27. Seven corpus tables](027-seven-corpus-tables.md)

**Removing content**

- [15. Policy is not in the program](015-policy-not-in-program.md)
- [16. The flag is the trace](016-flag-is-the-trace.md)

**Admins**

- [17. Admins](017-admins.md)

## Changing the list

- **A new decision** gets the next number and its own file, with the same front matter, and a line here.
- **A changed decision** is edited in place.
- **A reversed decision** keeps its file. Its status becomes `reversed`, with a sentence saying what replaced it, so the trace is not lost.

A decision can be changed, but it takes a strong case. Raise it in the project's discussions before changing a document.
