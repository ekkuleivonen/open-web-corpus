---
id: 62
title: "Every role is worked out from the list"
status: decided
topics: [peers, crawling]
summary: "Who does a chore is never chosen or written down. Any peer works it out from the role, what it is for, and the list of reliable peers, and every peer gets the same answer. The list names only the reliable peers."
---

# 62. Every role is worked out from the list

The network will have more roles over time: librarians and watchers now, and later whatever keeps an index or measures something. They all work one way.

**One method.** Who holds a role is worked out from three things: the role, what it is for, and the list of reliable peers in force.

- A shelf's librarians: `librarian`, the shelf's name, and the list ([decision 26](026-librarian-quorum.md)). A site's librarians are those of its shelf ([decision 67](067-sites-share-a-shelf.md)).
- A shift's watchers: `watcher`, the shift's number, and the list ([decision 61](061-watchers-and-the-list.md)).

Every peer that holds the same list gets the same answer, so no person appoints anyone. For a shelf's librarians the answer is where to start: which of the three is active is voted among them ([decision 68](068-librarians-agree-by-raft.md)), and which three they are changes only with a new list, as below. A site that was never crawled has librarians the moment someone asks for it: those of its shelf.

**Between lists, a shelf's librarians do not change.** Only a new list changes them ([decision 73](073-only-the-list-changes-a-shelfs-librarians.md)). When one of a shelf's librarians is gone, the other two work on until a list leaves it out. Which peers are a shelf's librarians at this moment is written in its catalogue, and after a new list the ones that were there bring in the ones it gives, one at a time, by a change to the catalogue that a quorum of them write down. The list gives the three to ask, and any of them says how far that handover has come.

**The list names only the reliable peers,** each with its score, what it offers and whether it is open. It names no roles. So it stays small however many sites and roles a network has.

**A new role is one new rule.** It says what the role is for, what it costs a peer, what it needs of a peer, how many peers hold it, and whether they must belong to different members. A librarian has to be reached by every peer that fetches its site, so open peers come first for it. A role that costs bandwidth favours the peers that offer more of it, as the librarians' ranking does, and what each reliable peer offers is on the list. The watchers, their notes and the list do not change.

**What is not a role.** Which peers hold which part of a site cannot be worked out, because it depends on which peers are willing and have room, and that changes faster than any list. A site's librarians write it in their catalogue. And the work every peer does, fetching pages and answering queries, needs no list.
