---
id: 42
title: "Three copies is the aim, and fewer are allowed"
status: decided
topics: [storage, crawling]
summary: "A capture is safe once two peers hold it. A part gets as many copies as there are peers willing to hold it, up to the network's number, and the bookkeeper tops it up as more become willing."
---

# 42. Three copies is the aim, and fewer are allowed

A network record says how many copies of each part are kept, three to start with. That is the aim, not a condition for crawling.

**Safe at two.** The peer that fetched a page keeps its capture until two peers have stored it. The sealing peer numbers each capture and passes it at once to every other holder of the part, which write it to their own open files in that order and seal the same segments (decision 33). It confirms the capture to the fetching peer once a second holder has it. A holder that was away, or that joins the part later, copies the segments it lacks and asks the sealing peer for the captures of the open file it missed.

**Fewer when it must be.** A part is held only by peers whose site minimums the site meets, and by the peers of the members who asked for the site (decision 41). When only two are willing it has two copies. When only the asking member's own peer is willing it has one, and that peer confirms a capture once it has stored it itself. The crawl runs all the same, and `owc status` says how many copies there are. A peer that leaves the network while it holds the only copy of a part takes that part with it, and is told so first. This is what lets a member bring in a site nobody else has asked for.

**Topped up.** On a regular round, a site's bookkeeper looks for a willing peer for every part that has fewer copies than the network asks for. The one routine covers a copy that was lost, a site whose numbers rose, and a peer that joined or changed its site minimums. To start with, the round runs once a day and whenever a crawl of the site finishes. The right pace is found in practice.

**One copy on an open peer,** where a willing one exists, so that any peer can reach every part whatever its own connection. If too much data piles up on the open peers, this rule changes.
