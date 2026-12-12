---
id: 26
title: "Librarians need a quorum"
status: decided
topics: [crawling, peers]
summary: "A shelf of sites has three librarians from different members, and peers that offer more bandwidth keep more catalogues. Two of three are needed to hand out work and to replace a stuck active one, and only a new fixed list of reliable peers changes which peers the three are. Where a network has fewer than three reliable peers, a shelf has the librarians there are."
---

# 26. Librarians need a quorum

Sites share a shelf ([decision 67](067-sites-share-a-shelf.md)), and a shelf has three librarians, which belong to three different members: the first three in the shelf's ranking of reliable peers that are open peers, passing over a peer whose member already has one. Every peer that fetches a site has to reach its librarians, and only an open peer can be reached by every other peer whatever router that peer is behind ([decision 38](038-direct-connections.md)). Where that leaves a place empty, the ranking is gone down again: first taking peers that are not open, still from members that have none of the three, and then any reliable peer. The ranking is weighted by the bandwidth each peer offers, so bigger peers keep more catalogues: bandwidth is what keeping a catalogue costs. So where fewer than three members have a reliable peer, one member's peers fill the places that are left. They are worked out from the shelf's name and the last fixed list, like every role ([decision 62](062-every-role-is-worked-out.md)). One of the three is active, and it hands out work only once a quorum of them have written the change down ([decision 63](063-a-standby-has-it-first.md)). If the network splits, the side with one pauses the sites of that shelf.

How the three keep the catalogue in step, and how one takes over from another, is Raft's ([decision 68](068-librarians-agree-by-raft.md)). Two of the three can act together to replace the active one, and only a new fixed list changes which peers the three are:

- **Replace the active one.** When the two standbys cannot reach the active librarian, they vote, and one of them becomes active. When a fetching peer tells a standby that it asked the active one for work and got none, and the standby sees in its copy of the catalogue that no work went out for ten minutes while pages wait, it calls a vote too. So a librarian that is online but stuck is replaced like one that is gone.
- **A new third comes with a new list.** Two librarians do not bring in a third by themselves: only a new fixed list of reliable peers changes a shelf's librarians ([decision 73](073-only-the-list-changes-a-shelfs-librarians.md)). When one of the three is gone, the shelf runs on two until a fixed list leaves it out and gives the next peer in the shelf's ranking. Then the old ones stop, and the new ones take the catalogue and start it again under that list. Nobody chooses the new one.

The active librarian can also step back by itself: when keeping catalogues takes it over its bandwidth offer, it hands the role to another and stays on as a standby.

One librarian of three never replaces another alone. It cannot tell whether the other two are gone or whether it is the one cut off.

Where a network has fewer than three reliable peers, a shelf has the librarians there are ([decision 72](072-a-network-grows-from-one-peer.md)). One works alone, and a second joins it when a fixed list gives one. Two need each other, and a third joins them when a fixed list gives one ([decision 68](068-librarians-agree-by-raft.md)).

The wait before a stuck active librarian is replaced, ten minutes to start with, is a setting in the network record.

Reads need no quorum. Any librarian can name the holders of a site on its shelf. If a holder is gone, the asking peer tries another. A standby that has fallen behind may omit a newly crawled site until it catches up ([decision 71](071-finding-every-part.md)).

When two are lost before a fixed list has left the first out, the crawls of the shelf's sites pause. The one that is left keeps the catalogue, and once a list of reliable peers that leaves the lost ones out is fixed (decision 43), the librarians it gives go on with the newest copy they got ([decision 73](073-only-the-list-changes-a-shelfs-librarians.md)). When all three are lost before a fixed list has left any out, the catalogue is lost with them, and the running crawls of the shelf's sites have to be asked for again. The peers that hold the sites' parts tell the new librarians what they hold.
