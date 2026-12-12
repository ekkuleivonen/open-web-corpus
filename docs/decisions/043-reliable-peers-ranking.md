---
id: 43
title: "The reliable peers are the top of a ranking"
status: decided
topics: [peers, crawling]
summary: "Peers are ranked by their time online over the last 30 and the last 7 days. The top share, a third to start with, are the reliable peers, named in a numbered list that every peer works out from the ranking before it and the watchers' notes, one for each shift of 6 hours."
---

# 43. The reliable peers are the top of a ranking

A fixed bar, such as "online 95% of the time", fails where a whole network is unreliable: nobody passes it, and the network has no librarians. So the line between the two kinds of peer (decision 25) is drawn by a ranking. A network always has its best peers as its reliable ones, whatever "best" is that month.

**The score.** For each peer, the share of time it was online over the last 30 days, and the same over the last 7 days. Its score is the average of the two. A new peer starts at the bottom and climbs, and a peer that was good for weeks and poor last week drops quickly. A new ranking is worked out from the ranking before it and the shift's notes, and from nothing older (decision 61). Proposed, and built: the two shares are kept as running averages, which is what lets it. Each shift moves a share from what it was towards the shift's time online by the length of a shift over the length of the period, and a peer new to the ranking starts from nothing. A tie is broken by peer id.

**The line.** A peer that answered no check since the last list is not ranked, so a dead peer does not keep a place. Of the peers that are ranked, the top share are the reliable peers: a third, to start with, rounded down. There are never fewer than three where there are three, because a shelf has three librarians, and where fewer peers are ranked, all of them are reliable. So ten ranked peers have three reliable ones, and thirty have ten.

**Who measures.** The shift's watchers ask each peer whether it is there, at random moments, and sign what they saw. A peer's time online is the middle value of what they saw, and a peer never reports its own ([decision 61](061-watchers-and-the-list.md)).

**The list.** The reliable peers are named in a numbered list, one for each shift, and a shift lasts 6 hours to start with. Nobody publishes it: every peer works it out from the ranking it holds and the watchers' notes, and it changes only when notes from at least two-thirds of the shift's watchers are there (decision 61). It carries each reliable peer's score, whether it is open, and the bandwidth it offers, which decides how many catalogues a peer keeps (decision 26). Every message about a shelf's catalogue names the number and the fingerprint of the list it was worked out from, and two peers whose lists differ swap the notes they hold before they act. The list comes from the ranking and the notes alone, so that makes them agree as long as both worked from the same ranking before and still keep those notes, and where not, the rule for neighbours of decision 61 brings them to one list.

The two periods, the share and how long a shift lasts are settings in the network record.

A weak network gets weak reliable peers: librarians vanish more often and crawls pause more. It gets worse gradually and keeps running. `owc stats` shows where the line falls, so its admins can see when to bring in better machines.
