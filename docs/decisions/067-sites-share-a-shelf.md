---
id: 67
title: "Sites share a shelf"
status: decided
topics: [crawling, peers]
summary: "A site does not have three librarians of its own. Sites share a shelf, and each shelf has up to three librarians and one catalogue. All sites sit in one sorted row by reversed site name, a shelf is a stretch of that row, a network starts with one shelf, and a shelf splits at the halfway mark of its load."
---

# 67. Sites share a shelf

With three librarians for every site, a reliable peer in a large network would keep a hundred thousand catalogues in step, each with a different pair of partners, and most of them for sites where nothing is happening. A site crawled once, for forty pages, would need three peers to start a catalogue of its own and keep it for ever.

**A shelf.** Sites share a **shelf**. A shelf has three librarians, or as many as there are reliable peers where that is fewer, and one catalogue, which covers every site on the shelf. So a reliable peer keeps a handful of catalogues, and a site nobody has crawled before costs nothing to set up: its shelf and its librarians are already there.

**What stays with the site.** Each site still has its own to-do lists, its own rate limit, its own postings and leases, and its own list of parts. A shelf's active librarian keeps them all, each apart from the others. "A site's librarians" are the librarians of its shelf.

**No peer is in charge.** Each shelf has its own librarians, worked out from the shelf's name and the last fixed list of reliable peers like every role ([decision 62](062-every-role-is-worked-out.md)). Where a network has three reliable peers or fewer, every shelf has the same librarians, and a split gives those peers a second catalogue to keep. As a network gains reliable peers, the shelves come to have different threes.

**One sorted row.** All sites are kept in one row, sorted by site name with its labels turned around: `com.example`, `org.wikipedia`, `uk.co.bbc`. A shelf is a stretch of that row: from one site name, which is on the shelf, up to another, which is not. The shelves together cover the row with no gap and no overlap. This is the layout that parts use for the pages of one site, so one rule and one check serve both.

**A network starts with one shelf,** which holds the whole row. Nobody guesses how many shelves a network needs.

**A shelf that is too heavy splits.** Its librarians find the site where the shelf's load reaches the halfway mark and cut the row just before it. The sites before the cut stay, and that site and the ones after it go to a new shelf with librarians of its own. Only that shelf changes. The cut is placed by measurement, so a shelf with one very large site can be cut right beside it, and a crowded stretch such as the sites under `com` simply gets more cuts. One site is never cut in two: a shelf that holds a single site may be heavier than the mark.

**Splitting is built with the shelves,** because it is how a network gets its second shelf.

**The map of shelves.** Every peer holds the list of cuts, which is a few bytes for each shelf ([decision 66](066-every-peer-announces-itself.md)). A peer with an old map does no harm: it asks the librarians of the shelf a site used to be on, and they say where it went.

**What this costs.**

- A site with a very large crawl shares its shelf's active librarian with the other sites there, until the shelf splits.
- When all three librarians of a shelf are lost at once, the running crawls of every site on it have to be asked for again, where it used to be one site.

**For queries.** Which peers hold a site is answered by one of its shelf's librarians, as before. A question that names no site, such as a member's own crawl requests, asks one librarian for each shelf, and not every reliable peer.

Proposed, the details:

- A shelf's load is the size of its catalogue and the traffic through its active librarian. The mark that splits a shelf is a setting in the network record.
- A shelf is known by the site name its stretch starts at, and its librarians are worked out from that name and the last fixed list. The first shelf starts before every site, at the empty name.
- A split is one change that a quorum of the shelf's librarians write down ([decision 68](068-librarians-agree-by-raft.md)). The new shelf's librarians start from the half of the catalogue that is theirs, and take over its sites once they hold it.
- A new map of shelves is passed on like the rest of what every peer holds.
- Two shelves that have become light are not joined again.

Weaknesses named, and not built against:

- A member can aim at a shelf as they could at a site: make peer keys until one ranks among its first three. It gets one place of three.
