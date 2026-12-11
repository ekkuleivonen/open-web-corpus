---
id: 64
title: "Work is posted on boards, and peers come to it"
status: decided
topics: [crawling, peers]
summary: "A librarian never looks for peers to do a site's work. Each reliable peer keeps a board of the sites it has work for, free peers watch boards and ask for a lease, and the site with the fewest pages left is taken first. Fetching is not a role."
---

# 64. Work is posted on boards, and peers come to it

A site's to-do list sits with its active librarian, and the peers with time to spare are somewhere else. One side has to find the other.

**The peer asks.** A peer with capacity to spare asks for work, and a librarian answers with a lease. A librarian never looks for peers. To do that it would have to know of every peer whether it is awake, busy or reachable. A peer that asks is awake and free, and it is the one that starts the connection: directly where it can, and over the reliable peer's open lines where it cannot ([decision 38](038-direct-connections.md)). A peer that sleeps stops asking, and nobody has to notice.

**Fetching is not a role.** A role is how other peers find whoever holds it ([decision 62](062-every-role-is-worked-out.md)), and nobody needs to find a fetching peer: it comes to the work. The peers that could fetch change by the minute, so no list could name them. The lease is the short turn a fetching peer takes on a site, handed out by the one place that sees all of that site's work.

**Boards.** Every reliable peer keeps a **board**: the sites of the shelves it is the active librarian of that have room for more fetching peers, one **posting** for each. A posting says:

- the site
- how many members asked for it, so that a peer can check its site minimum from the board
- how many more fetching peers it has room for
- how many pages are left
- how long it has waited

Nothing is sent to every peer. A posting is seen only by the peers that are free and watching that board.

**Peers watch boards.** A free peer keeps a line open to some reliable peers and is told when their boards change. So everyone watching a board sees a new posting at the same moment, and where free peers are watching, a crawl of a hundred pages gets them within about a second. A member who tries a small crawl, looks at the result and tries another does not wait for peers to come by.

**Who chooses what.**

- **The peer picks the posting.** Its own member's crawl requests come first. Then the sites that meet its site minimum and that it is not already working ([decision 41](041-site-minimums.md)), the one with the fewest pages left first. So a small crawl goes ahead of a large one, which loses a few seconds.
- **The librarian chooses among the peers that came,** and decides how large the lease is.

**A peer that is working a site stays.** It gets its next lease from the site's active librarian and reads no board for it. When that librarian is replaced, the peer asks the new one. And the peer of the member who asked takes its own crawl request at once. So boards decide only how fast more peers arrive.

**Built to be tuned.** Three rules decide how work and peers meet: what a posting says, how a peer picks, and how a librarian chooses. Each is kept in one place in the program, with nothing else mixed in, and a pretend network of many peers measures a change to any of them before a real network sees it. Preferring peers in one country for a site, treating crawl requests fairly, or leaving fetching to the peers that are poor at other work would each change one of the three.

Proposed, the details:

- A lease is about 20 addresses and lasts a minute and one gap at its pace.
- A free peer watches up to a few dozen boards, picked at random, and all of them where a network has no more than that.
- A librarian takes the peers that came in the order they came.
- A peer watches a board by asking and waiting. It asks the reliable peer to say when its board differs from the one the peer last saw. The reliable peer answers at once when it does, and after half a minute when it does not, and the peer asks again. So a reliable peer keeps no list of who is watching, and a peer that sleeps stops asking. The waiting question also keeps the connection between the two open.

Weaknesses named, and not built against:

- In a very large network a free peer watches only some boards, so a site can wait a short while for more peers while a free peer watches other boards.
- Nobody sees the whole network, so a rule such as fairness between crawl requests holds roughly and not exactly.
