---
id: 63
title: "A standby has it first"
status: decided
topics: [crawling]
summary: "A shelf's active librarian hands out no lease, and accepts no links and no crawl request, until a quorum of the shelf's librarians have written the change in their own copies of the catalogue. An election within the same librarian group preserves confirmed changes; handover after losses has different guarantees."
---

# 63. A standby has it first

A shelf's three librarians each keep a copy of its catalogue, and one of them is active ([decision 26](026-librarian-quorum.md)). If the active one acted first and told the standbys afterwards, whatever it did in between would be lost with it.

**The rule.** The active librarian writes each change to the catalogue as a numbered entry and sends it to both standbys. It acts on the entry only once a quorum of the three hold it: itself and one standby. That covers every change: a lease handed out, the links a peer returned, a crawl request taken in.

**What it gives.**

- **An election within the same group preserves confirmed changes.** Every entry that was acted on is held by two of the three, so any two of them have it between them. The site misses no link, and no lease is handed out twice.
- **A replaced librarian starts nothing new.** Once the standbys have replaced the active one, they confirm nothing more from it. A librarian that is cut off, and still believes it is active, gets no new change confirmed. A confirmation that was already on its way may still reach it, for a lease the new active librarian also holds, so no page is handed out twice. So while both sides of a split network hold the same list of reliable peers, a site is never fetched at twice its rate, not even for a moment.
- **The quorum is checked with every entry.** "Can reach another librarian" means that another one has just confirmed.

**What it costs.** One exchange with a standby for each lease, not for each page. A lease covers about a minute of fetching, and the active librarian prepares the next leases while peers work. So a site is fetched as fast as before, and only the first page of a crawl waits.

How the three keep the entries in step is Raft's, and not rules of our own ([decision 68](068-librarians-agree-by-raft.md)). The details first proposed here, turn numbers and how a librarian catches up, are replaced by it.

Where a network has fewer than three reliable peers, a shelf has the librarians there are. One works alone, and two need each other.

A handover to a new group after old librarians are lost can lose catalogue changes and repeat work; [decision 73](073-only-the-list-changes-a-shelfs-librarians.md) specifies that case.
