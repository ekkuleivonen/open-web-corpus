---
id: 63
title: "A standby has it first"
status: decided
topics: [crawling]
summary: "A site's active librarian hands out no lease, and accepts no links and no crawl request, until one of the two standbys has written the change in its own copy of the catalogue. So a takeover loses nothing, and a librarian that has been replaced can do nothing."
---

# 63. A standby has it first

A site's three librarians each keep a copy of its catalogue, and one of them is active ([decision 26](026-librarian-quorum.md)). If the active one acted first and told the standbys afterwards, whatever it did in between would be lost with it.

**The rule.** The active librarian writes each change to the catalogue as a numbered entry and sends it to both standbys. It acts on the entry only once one of them has confirmed that it wrote it down. That covers every change: a lease handed out, the links a peer returned, a crawl request taken in.

**What it gives.**

- **A takeover loses nothing.** Every entry that was acted on is held by two of the three, so any two of them have it between them. The site misses no link, and no lease is handed out twice.
- **A replaced librarian can do nothing.** Once the standbys have replaced the active one, they confirm nothing more from it. A librarian that is cut off, and still believes it is active, hands out no work. So while both sides of a split network hold the same list of reliable peers, a site is never fetched at twice its rate, not even for a moment.
- **The quorum is checked with every entry.** "Can reach another librarian" means that another one has just confirmed.

**What it costs.** One exchange with a standby for each lease, not for each page. A lease covers about a minute of fetching, and the active librarian prepares the next leases while peers work. So a site is fetched as fast as before, and only the first page of a crawl waits.

Proposed, the details:

- Each takeover raises a turn number, and every entry names its turn. A librarian refuses entries from an earlier turn.
- Before it acts, a new active librarian takes from the other one any entries it lacks.
- A standby that fell behind asks for the entries after its last one. A newcomer, or one too far behind, takes a whole copy.
- An entry that no standby confirmed was never acted on. A librarian that comes back drops the entries the others do not have.
- Where a network has fewer than three reliable peers, a site has the librarians there are. One works alone, and two need each other.
