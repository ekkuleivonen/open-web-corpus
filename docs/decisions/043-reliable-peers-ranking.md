---
id: 43
title: "The reliable peers are the top of a ranking"
status: decided
topics: [peers, crawling]
summary: "Peers are ranked by their time online over the last 30 and the last 7 days. The top share, a third to start with, are the reliable peers, named in a numbered list that is published every 6 hours."
---

# 43. The reliable peers are the top of a ranking

A fixed bar, such as "online 95% of the time", fails where a whole network is unreliable: nobody passes it, and the network has no bookkeepers. So the line between the two kinds of peer (decision 25) is drawn by a ranking. A network always has its best peers as its reliable ones, whatever "best" is that month.

**The score.** For each peer, the share of time it was online over the last 30 days, and the same over the last 7 days. Its score is the average of the two. A new peer starts at the bottom and climbs, and a peer that was good for weeks and poor last week drops quickly.

**The line.** A peer that answered no check since the last list is not ranked, so a dead peer does not keep a place. Of the peers that are ranked, the top share are the reliable peers: a third, to start with, and never fewer than three where there are three, because a site needs three bookkeepers.

**Who measures.** A few reliable peers ask each peer whether it is there, at random moments, and sign what they saw. A peer never reports its own time online.

**The list.** The reliable peers are named in a numbered, signed list, published every 6 hours to start with. It carries the bandwidth each of them offers, which decides how many sites' books a peer keeps (decision 26). Every message about a site's books names the number of the list it was worked out from, and a peer with an older list fetches the newer one before it acts.

The two periods, the share and how often the list is published are settings in the network record.

A weak network gets weak reliable peers: bookkeepers vanish more often and crawls pause more. It gets worse gradually and keeps running. `owc stats` shows where the line falls, so its admins can see when to bring in better machines.

Not settled: which peer publishes the list. Proposed: an admin's peer, by itself, with no person involved.
