# Open Web Corpus: Decisions

The settled design choices and their reasoning, one file per decision. The [architecture](../architecture/README.md) shows where each applies. These are living specifications: `decided` means the choice is settled, not that it is implemented. Proposed details and open questions remain labelled within the files; implementation progress belongs in GitHub issues and milestones.

Decisions are grouped by the same topics as the architecture. Find the ones that matter to your task below and open only those. Each file starts with front matter: its number, title, status, topics and a one-line summary. A decision is listed under its first topic.

**[project](../architecture/project.md)**: the rules the whole design follows, and what is left out

- [1. What Open Web Corpus is](001-what-it-is.md)
- [2. Public web data and network crawling policies](002-scope.md)
- [18. Accepted weaknesses](018-accepted-weaknesses.md)
- [21. Success is adoption](021-success-is-adoption.md)
- [22. The project](022-the-project.md)
- [23. No AI in the tables or the corpus](023-no-ai.md)
- [28. The program is written in Rust](028-rust.md)
- [72. A network grows from one peer](072-a-network-grows-from-one-peer.md)
- [78. The network starts again from its requirements](078-the-network-starts-again.md)
- [81. Choose peers when there is work to share](081-sharing-work.md)

**[peers](../architecture/peers.md)**: what a peer is, and what it holds

- [3. One product: the network](003-one-product-the-network.md)
- [6. Shared by default](006-shared-by-default.md)
- [24. Fetch when needed](024-fetch-when-needed.md) (withdrawn by 78)
- [25. Two kinds of peer](025-two-kinds-of-peer.md) (withdrawn by 78)
- [34. Every capture is signed](034-signed-captures.md)
- [37. A member has a key of their own](037-member-key.md) (withdrawn by 78)
- [43. The reliable peers are the top of a ranking](043-reliable-peers-ranking.md) (withdrawn by 78)
- [61. Watchers measure, and every peer works out the list](061-watchers-and-the-list.md) (withdrawn by 78)
- [62. Every role is worked out from the list](062-every-role-is-worked-out.md) (withdrawn by 78)
- [66. Every peer announces itself, and every peer holds the announcements](066-every-peer-announces-itself.md) (withdrawn by 78)

**[admin](../architecture/admin.md)**: a network's configuration, admins and membership

- [4. In or out](004-in-or-out.md)
- [5. Configuration is found by running a network](005-configuration.md)
- [17. Admins and owners](017-admins-and-owners.md)
- [20. The main network is the default](020-main-network.md)
- [52. An admin approves every member](052-an-admin-approves-every-member.md)
- [55. An access request carries an optional note](055-an-access-request-carries-a-note.md) (withdrawn by 78)

**[networking](../architecture/networking.md)**: how peers connect, and what others can see

- [82. Start with Iroh, build the corpus rules](082-iroh-first.md)
- [14. How peers connect is benchmarked first](014-connecting-peers.md) (reversed by 38, itself withdrawn by 78)
- [38. Peers connect directly](038-direct-connections.md) (withdrawn by 78)
- [39. What a member does travels through other peers](039-what-a-member-does-travels-through-peers.md) (reversed by 37)
- [69. A peer keeps a few neighbours](069-a-peer-keeps-a-few-neighbours.md) (withdrawn by 78)
- [77. A dial-back comes under a one-off key](077-a-dial-back-comes-under-a-one-off-key.md) (withdrawn by 78)

**[crawling](../architecture/crawling.md)**: crawl requests, crawls and rate limits

- [7. No budget for crawl requests yet](007-no-request-budget.md)
- [8. The site is the unit](008-the-site-is-the-unit.md)
- [9. A crawl request is the one way in](009-requests.md)
- [10. Two rate limits](010-two-rate-limits.md)
- [26. Librarians need a quorum](026-librarian-quorum.md) (withdrawn by 78)
- [30. Every address has one normal form](030-normal-form.md)
- [32. How a fetch is made](032-how-a-fetch-is-made.md)
- [35. A crawl, asked for by a crawl request](035-crawl-and-crawl-request.md)
- [36. How a crawl runs on one peer](036-how-a-crawl-runs.md)
- [40. Protecting the connection a peer runs on](040-protecting-the-connection.md)
- [41. Each peer says which sites it works on](041-site-minimums.md)
- [53. OWC does not bypass bot blockers](053-bot-blockers-are-not-got-past.md)
- [60. A rendered page counts once](060-a-rendered-page-counts-once.md)
- [63. A standby has it first](063-a-standby-has-it-first.md) (withdrawn by 78)
- [64. Work is posted on boards, and peers come to it](064-work-is-posted-on-boards.md) (withdrawn by 78)
- [65. What is written down as work happens](065-what-is-written-down.md)
- [67. Sites share a shelf](067-sites-share-a-shelf.md) (withdrawn by 78)
- [68. A shelf's librarians agree by Raft](068-librarians-agree-by-raft.md) (withdrawn by 78)
- [73. Only the list changes a shelf's librarians](073-only-the-list-changes-a-shelfs-librarians.md) (withdrawn by 78)

**[storage](../architecture/storage.md)**: what is kept, and how

- [11. Parsing happens at capture](011-parsing-at-capture.md)
- [12. When full, stop](012-when-full-stop.md)
- [29. What counts as text, and how it is read](029-text-and-format.md)
- [31. A redirect is a capture, not a page](031-redirects.md)
- [33. Captures land in an open file, then a segment](033-open-files-and-segments.md)
- [42. Three copies is the aim, and fewer are allowed](042-copies.md) (withdrawn by 78)
- [44. How a document becomes characters](044-how-a-document-becomes-characters.md)
- [46. One parser version](046-one-parser-version.md)
- [47. What `dom` holds](047-what-dom-holds.md)
- [48. What `links` holds](048-what-links-holds.md)
- [49. JSON rows, from documents and from scripts in pages](049-json-rows.md)
- [50. CSV and TSV are read strictly](050-csv-and-tsv.md)
- [57. Rows are kept beside each segment](057-rows-beside-segments.md)
- [70. Parts are sorted stretches of a site, split past 1 GiB](070-part-size-and-splitting.md) (withdrawn by 78)

**[queries](../architecture/queries.md)**: the tables and how a query runs

- [13. SQL in, results out](013-sql-in-results-out.md)
- [19. No judgement of use](019-no-judgment-of-use.md)
- [27. Eight corpus tables](027-corpus-tables.md)
- [45. The whole text of every kept capture is in `documents`](045-the-whole-text-is-always-there.md)
- [56. `hosts` is worked out when asked](056-hosts-is-worked-out-when-asked.md)
- [58. Three limits on a query](058-query-limits.md)
- [59. Flags, and the flagger](059-the-flagger.md)
- [71. How a query learns every part it needs](071-finding-every-part.md) (withdrawn by 78)

**[removal](../architecture/removal.md)**: how content is removed

- [15. Policy is not in the program](015-policy-not-in-program.md)
- [16. The removal is the trace](016-removal-is-the-trace.md)

**[cli](../architecture/cli.md)**: the commands a member and an admin type

- [51. The peer runs on its own, and commands talk to it](051-peer-process-and-control.md)
- [74. One data folder for the app and the terminal](074-one-data-folder.md)
- [80. The command line lists peer folders and reads the diary as JSON](080-structured-network-and-diary-reads.md)

**[gui](../architecture/gui.md)**: the desktop app

- [54. The desktop app is a control client](054-the-desktop-app-is-a-control-client.md)
- [75. The app and owc come from one build](075-the-app-and-owc-come-from-one-build.md)
- [76. The macOS app links its owc onto PATH when asked](076-the-macos-app-links-owc-onto-path.md)
- [79. The desktop app controls one peer at a time](079-local-and-remote-peers.md)

## Changing the list

- **A new decision** gets the next number and its own file, with the same front matter, and a line here under its topic.
- **A changed decision** is edited in place.
- **A reversed decision** keeps its file. Its status becomes `reversed`, with a sentence saying what replaced it, so the trace is not lost.
- **A withdrawn decision** keeps its file and number, with status `withdrawn` and a sentence naming the decision that withdrew it. Its old text is not kept in the file. The decisions of the first network were withdrawn by [decision 78](078-the-network-starts-again.md); use the [requirements](../network/requirements.md), [facts](../network/facts.md) and [Iroh assessment](../network/iroh.md) for the new design.

Wording and references can be corrected in place while preserving the choice and its reasoning. A substantive change needs discussion and a settled answer before the decision is updated. Preserve rejected alternatives and reversals that explain the design. If code and a settled decision disagree, report the conflict rather than changing the decision to match the code.
