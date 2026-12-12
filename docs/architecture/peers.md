---
topic: peers
summary: "What a peer is, whose it is, the two kinds of peer, and what each one holds."
decisions: [3, 6, 24, 25, 26, 34, 37, 40, 41, 43, 46, 51, 61, 62, 64, 65, 66, 67, 69, 72, 73]
---

# Peers

A peer is one running copy of OWC, belonging to one member in one network. This document describes the design; **Decided**, **Proposed** and **Open** mark how settled a choice is.

## Parts of a peer

A peer is a single program with these parts.

| Part | Job |
|---|---|
| Fetcher | Takes crawl work, requests pages within the rate limits, records every fetch, failed or not. |
| Store | Keeps sealed batches called segments: capture records and their raw text, for part of one site, each with a rows folder beside it that holds what the parsers made of it. |
| Parsers | Turn each kept document into rows: HTML, XML, JSON, CSV and TSV. Fixed, with one version for all of them. |
| Tables | Rebuildable rows, in Parquet (a standard columnar file format). |
| Query engine | Runs SQL over local tables and asks other peers for the rest. Uses Apache DataFusion; see [queries](queries.md). |
| Network module | Finds peers, moves data and notes, takes and hands out work. Uses libp2p over QUIC; see [networking](networking.md). |
| Command line | SQL and every other action. |
| Local database | SQLite for settings, work in progress and notes. *(Proposed)* |
| Diary | Two files of a fixed size recording what happened to the peer and how long it took. |

## Peer identity

Every peer creates an Ed25519 key pair on first run. The private half is its **peer key**, which never leaves the machine. The public half is its **peer id**, the peer's identity. Captures and the peer's other work are signed with the peer key, each under a label that says what is signed. *(Decided: see decision 34.)*

## Members and their peers

The first peer creates the member key. Every additional peer in that network receives a copy and has its own peer key. Membership passes identify peers belonging to the same member. See [keys and identity](admin.md#keys-and-identity) for approval, transfer and exposure. *(Decided)*

Where possible, spread copies of a part, librarians for a shelf and watchers for a shift across members. Have a different member’s peer check work. If there are too few willing members, one member’s peers may fill the remaining roles or hold every copy. *(Proposed)*

## One network per peer

A machine can run separate peers for different networks at the same time, each in its own folder under `<data>/networks/<name>/` with its own peer key, member key and process. Leaving a network keeps that network's data behind in its own folder. *(Decided: see decisions 3, 37 and 51.)*

## Reliable peers

Laptops that sleep and machines that never do must both work. Each peer's time online is measured and published, and a peer is either reliable or not. There are no other tiers. A librarian is not a third kind: keeping catalogues is one of the chores of reliable peers, and the open ones come first for it. The chores that need staying power go to reliable peers: keeping catalogues, watching which peers are online, holding the shared state, and holding the copies that must always be reachable.

A peer that stops being reliable loses these chores through the role rules; a shelf changes librarians only when the new list is fixed. Reliable is about being online, not about being called: a reliable peer that is not an open peer does its chores over its open lines (see [networking](networking.md#open-lines)). A laptop crawls, computes and holds extra copies while it is awake. *(Decided: all kinds must work, two kinds only, and the chores of reliable peers; see decisions 25, 61 and 62. Proposed: the rest.)*

## Ranking and measurement

Reliable peers are the top of a ranking by measured availability. A fixed threshold such as “online 95% of the time” could leave a weak network with no librarians. [Decisions 43](../decisions/043-reliable-peers-ranking.md) and [61](../decisions/061-watchers-and-the-list.md) settle the ranking and measurement rules.

### Availability score

For each peer, the share of time it was online over the last 30 days, and the same over the last 7 days. The score is the average of the two. A new peer starts at the bottom and climbs, and a peer that was good for weeks and poor last week drops quickly.

### Reliable share

A peer that answered no check since the last list is not ranked, so a dead peer does not keep a place. Of the peers that are ranked, the top third are the reliable peers: never fewer than three where there are three, and all of them where there are fewer.

### Watchers

Time is cut into numbered **shifts** of 6 hours, numbered from the clock, so the numbers keep rising whatever happens to the network. How long a shift lasts is set when a network is created. Each shift has up to seven **watchers**, reliable peers, no more than two of them from one member where there are enough members. Each of them asks every peer whether it is there, twelve times a shift at random moments, and at the end of the shift signs one note of what it saw and publishes it: for each peer, the share of checks it answered, what its announcement offered, and whether the watcher reached it at an address its announcement names.

The note says nothing about the watcher itself. For each peer it names the member the peer belongs to, which the watcher copies from the signed records it holds, leaving out a peer whose member it cannot establish or whose member is removed.

A peer is ranked only where more than half of the counted notes other than its own name it with the same member, so no peer looks at the records it holds to work out a list. A peer's time online in a shift is the middle value of what the counted notes other than its own say, a note that does not speak of it, or names another member for it, saying it was not seen, so where three or more notes count, one watcher that lies can neither move a peer past what the honest ones saw nor put on the list a peer they did not see. A peer never reports its own time online.

### List of reliable peers

The **list of reliable peers** gives each reliable peer’s score, offer and open status. Peers derive the same list from the same ranking and signed watcher notes. An empty ranking leaves the previous list in force.

Each catalogue message identifies its list by restart number, shift number and fingerprint, and says whether it is fixed. Peers with different lists exchange notes. If their starting rankings differ or they no longer hold the relevant notes, they compare lists using the [rule of voices](#joining-and-returning).

### Updating the list

A new list is worked out only when notes from at least two-thirds of the shift's watchers are there: two of three, five of seven. At most one side of a split network has that many, so only one side makes a new list and the other keeps the list it had. Without the rule each side would find the other offline, make its own list and pick its own librarians, and every site would be fetched at twice its rate.

### Missing notes

When too few notes arrive, the list in force stays for another shift. In a network with more reliable peers than watchers, spread over enough members, the next shift has other watchers, so it recovers by itself when it loses some of its reliable peers. Meanwhile every site with two of its three librarians carries on.

### Restart after a disaster

If so many reliable peers are lost at once that no shift can gather notes from two-thirds of its watchers, the list never changes again: most of them in a large network whose reliable peers are spread over many members, and more than a third in one so small that every reliable peer is a watcher. The peers that are left cannot tell that from being cut off themselves. An owner then signs a new first list, from the peers that answer, with a restart number one higher, so that it is newer than every list before it (see [admin](admin.md)). The catalogues and the data stay as they are.

### The first peer

The peer that creates a network is its only reliable peer, its only watcher and every site's librarian. While a shift has one watcher, nobody can check it, and it stays on the list. From the second watcher on, each is checked by the others. As peers arrive, the same rules spread the roles out. A lab where one person runs every machine starts the same way.

### Joining and returning

A new peer or one returning after a long absence starts from the ranking, list and notes supplied by its first contact. It checks that list against its neighbours’ summaries. Each peer counts itself as one [voice](../glossary.md#voice) and each member among its neighbours as one more, including its own member. Conflicting or missing reports from a member’s peers count as one voice naming nothing.

The peer takes another list if more than half its voices name it. At exactly half it keeps its own, unless its list predates the retained shifts and the other list was worked out later. This lets a returning peer catch up even in a two-peer network.

Taking a list discards fixed lists from that shift onwards. For missing earlier fixed lists, a majority of the other voices must agree. The peer asks those voices in turn, once each, and moves back a shift if none supplies the list. It rejects a list if its notes show it was not fixed. [Decision 61](../decisions/061-watchers-and-the-list.md) describes how peers check replies and handle silence.

For a [handover](crawling.md#handover-transfer-details), the peer tells each librarian how far back it holds every fixed list it needs. It counts every shift from the last list it was handed or took onwards, even where a list it worked out never became fixed. For earlier shifts it counts only those for which it holds a fixed list. If it has taken no list since the network’s first list or an owner’s restart, it counts even the shifts before that start. So the first peer starts its shelf at once. A peer that took a list cannot tell whether an earlier missing list ever became fixed. Until it gets that list or the shift falls outside the shifts it keeps, that gap can delay a handover by up to a day.

The two periods, the share, how long a shift lasts and how many watchers it has are settings in the network record. The planned `owc stats` command shows where the line falls, so a network's members can see when its reliable peers are weak.

*(Decided: see decisions 61 and 72, including the rule of voices: who has a voice, more than half, the tie and being away, earlier fixed lists by the same rule and the fixed lists a peer gives up when it takes a list, and the three weaknesses of that rule named below. Proposed, and built: how the watchers are drawn and how often they check, what a note and a list carry, when a list is fixed, how a list is named, the restart list, how a handed-over list is asked for and checked, and the size limits. Open: how many shifts of notes a peer keeps; four for now.)*

## Assigning roles

Peers work out who holds a role from the list. An owner can sign a restart list after a disaster, as described above. Any peer works it out from the role, what it is for, and the list in force: a shelf's librarians from the shelf's name, a shift's watchers from the shift's number. Every peer with the same list gets the same answer. For librarians it is the last fixed list that counts: only a new fixed list changes which three they are, and which of them is active is voted among them.

A role added later is one more rule of the same kind, and the list still names only the reliable peers. Which peers hold which part of a site is not a role: it depends on who is willing and has room, so a site's librarians write it in their catalogue. *(Decided: see decisions 62 and 73.)*

**Proposed:** a list becomes fixed when two-thirds of the watchers for the shift in which it is in force name its fingerprint in their notes, or when it ages beyond the retained shifts. Peers keep four past shifts of notes and fixed lists, plus the next shift. Late notes for the preceding shift then stop changing it. A first or restart list is fixed immediately. [Decision 61](../decisions/061-watchers-and-the-list.md) specifies the rule and restart ordering.

## State held by each peer

Signatures allow peers to check shared records regardless of their source. Peers derive ordinary lists of reliable peers from the previous ranking and signed watcher notes. An owner signs a restart list. New or long-absent peers bootstrap from the ranking supplied by their first contact. *(Decided: see decisions 24, 61, 66 and 72. Proposed: the rest of the split.)*

| Who | Holds |
|---|---|
| Every peer | A copy of the member key, its own peer key and membership pass, the admins' ids, the removed list, and the parts of the corpus placed on it. And what it takes to find the others: the newest announcement of every peer, the ranking in force, the watchers' notes and the fixed lists of the last few shifts, the list of reliable peers it works out from them, and the map of shelves (decision 66). |
| Reliable peers | Also the rest of the shared state: the network record, the member list and the removals. And the catalogues of the shelves they keep (see [crawling](crawling.md)). |
| Fetched when needed, and cached | The rules, the settings, and anything else in the rows above that a peer does not hold. |

## The peer’s diary

A peer writes one line for each thing that happened to it and each thing that took time: watching a board, asking for a lease, trying to connect to another peer. Each line has the time, what happened, how long it took, and the ids it concerns, such as the crawl and the lease. The diary is a file of a fixed size in the peer's data folder, and when it is full the oldest lines go.

Only the peer's own member reads it, it never leaves the machine by itself, and no query is written in it. In the test world, where every peer is ours, the diaries of all peers are collected and joined, to follow one crawl request across every peer it touched. No diary is collected from a network's peers. *(Decided: see decision 65.)*

### Diary files and lines

The diary is two files in the network's folder of the data folder: `diary.jsonl` and `diary.older.jsonl`. Each holds at most 16 MiB. When `diary.jsonl` is full it becomes `diary.older.jsonl`, the lines that were there go, and a new `diary.jsonl` starts, so a peer's diary never takes more than 32 MiB. Each line is one JSON object: `time`, when the line was written, in UTC to the microsecond; `what` happened; `took_ms`, for a thing that took time, which ended at `time`; and the ids it concerns, such as `crawl`, `site` and `peer`.

A text in a line is cut to its first 4 KiB, so a line stays short however long an address or another peer's error is. Lines are written to the file by a thread of the peer's own. A line is dropped when 4,096 lines are already waiting for it, or when the file cannot be written, so the diary never holds up or fails the work it describes.

A line left half written, by a write that failed or a peer that stopped, is ended where it was cut, so the next line starts on a line of its own. *(Proposed)*

### Diary event reference

The event names and fields below are **Proposed**. The diary records events without request or answer bodies.

| `what` | When | Besides the time |
|---|---|---|
| `peer_started`, `peer_stopped` | The peer starts or stops | `peer`; on stopping, how long it ran, and the `problem` if it stopped because of one or could not start |
| `crawl_started`, `crawl_carried_on`, `crawl_ended` | A crawl starts, carries on after a stop, or ends | `crawl`, `pattern`, `from` and `limit`; at the end how it ended (`finished`, `capped`, or `stopped` when the peer stopped or the store failed), how many captures it kept, and how long it ran |
| `fetch` | A crawl fetched a page and parsed what came back | `crawl`, `site`, `address`, the HTTP `status` if one came back, the `problem` (the capture's flag) if there is one, so a fetch cut off after its status has both, `waited_ms` for its turn under the site's pace, `took_ms` from sending the request to the end of the answer, or to where the fetcher stopped reading it, as in the capture's `response_time`, and `parse_ms` for parsing what came back |
| `connected`, `disconnected`, `connect_failed` | A connection to another peer is made, lost, or could not be made. Every `connected` has its `disconnected`. A [dial-back](../glossary.md#dial-back) this peer makes is not written; one another peer makes to check this peer's reach is, under the peer id made for it, since it looks like any other until its nonce arrives | `peer`, `address` as a multiaddr, `direction` (`in` or `out`), how long it took to make, and the `problem` |
| `dial_back` | A dial-back came in, to check this peer's reach | `peer`, the peer id made for that dial-back, and the `problem` if no check of this peer's reach waits for its nonce. A connection carries one nonce at most, so it gives one line at most |
| `call_back`, `simultaneous_dial` | A try to reach a peer that is not open, asked for through one of its open lines | `peer`, `via`, how long it took, and the `problem` if it failed |
| `line_made`, `line_lost`, `held_line_made`, `held_line_lost` | One of this peer's open lines, or one it holds for another peer, starts or ends | `holder`, or `for` |
| `reach_changed`, `port_map_changed` | How this peer can be reached changes, or its router's port mapping does | `reach`, `ipv4` and `ipv6`; or `port_map` and its `address` |
| `work_answered`, `work_refused`, `work_timed_out`, `work_failed` | A [work request](../glossary.md#work-request) this peer sent is answered; is refused, because the other peer is busy or will not take it; gets no answer within the time limit this peer gave; or cannot be sent, or loses its connection | `peer`, the `kind`, and the `crawl_request`, `crawl` and `lease` it names, how long it took, and the `problem`. Never the body |
| `work_handled` | A work request from another peer is answered or turned away, written once the answer was sent or could not be | `peer`; the `kind` and the ids it names, unless it was refused before they were read; how long it waited for its answer; and the `problem` if it was not answered or the answer did not reach the asker. Never the body |
| `state_fetched`, `state_sync_failed` | Shared state came from another peer and was checked, or asking for it failed, or what came was not what was asked for or could not be verified | `peer`, which `part` of the shared state (`announcement_numbers`, `announcements`, `note_ids`, `notes`, `restart_list` and `list` among them), how long it took, and the `problem` |
| `announcement_signed` | This peer signed a new announcement of itself | its `number`, `reach` and the `addresses` it names |
| `announcements_not_saved` | The log of announcements could not be opened or written; the peer carries on with what it holds | the `problem` |
| `neighbour_picked`, `neighbour_refused`, `neighbour_lost`, `neighbour_swapped`, `neighbour_let_go` | A peer this peer asked to be its neighbour said yes, or said it has as many as it accepts; a neighbour was lost, or said it no longer counts this peer, or was not heard from for too long; a neighbour this peer picked was let go to pick another, or let go because this peer is not open | `peer` |
| `peer_reached` | A try to reach a peer by its peer id, from its announcement | `peer`, how long it took, and the `problem` if it failed |
| `list_in_force` | The list of reliable peers in force changed, or became fixed | its `restart`, `shift` and `fingerprint`, whether it is `fixed`, how many peers are `ranked` and `reliable`, and how many `notes` of its shift count |
| `list_handed` | This peer took a list another peer handed it | `peer`, and the list's `restart`, `shift` and `fingerprint` |
| `list_not_read` | The saved list could not be read when the peer started; it starts with none and is handed one | the `problem` |
| `note_published` | This peer, a watcher, saved and sent its note for a shift | the `shift`, and how many `peers` it speaks of |
| `restart_signed` | This peer's owner signed a restart list, and it was saved and sent | the `restart` number, the `shift`, and how many `peers` it names |

## Announcements

A peer signs a short **announcement** with its peer key: its peer id and member id, how to reach it (its network addresses if it is open, or the open peers that hold its lines if it is not, and its reach), what it offers and how much storage it is using, and a number that goes up so the newest one wins. Publication timing is specified [below](#validation-and-publication).

A peer passes announcements on to its neighbours (see [networking](networking.md)), and every peer keeps the newest one of every peer. A peer can therefore look up how to reach another without asking. The proposed propagation time for a changed address is about half a minute; it is not a delivery guarantee. See [size and cost](#announcement-size-and-cost) for the memory and disk estimates. *(Decided: see decision 66.)*

### Validation and publication

The following mechanics are **Proposed**.

- An announcement carries the peer's membership pass, so any peer can check it without holding the member list. A peer keeps one only if it is signed by the peer it names, the pass is valid for that peer and names the same member, that member is not removed, and it is at most 1,280 bytes, with at most 8 addresses, or 4 open peers that hold its lines with at most 2 addresses each (see [size and cost](#announcement-size-and-cost)). When a member is removed, the announcements of its peers go.
- Announcement numbers increase across restarts, subject to the [clock rules below](#announcement-numbers).
- A peer checks every quarter of a second whether how to reach it or what it offers has changed, and signs a new announcement at once if so. A peer started again keeps how to reach it as the announcement it holds says until it has found out its reach for the first time, so it never announces that its reach is unknown in the meantime. In the same way it keeps the storage the announcement it holds says until it has measured its storage for the first time, and announces that first measurement at once. After that, for the storage it uses alone, it signs one no more than once a shift. The program measures the storage of the peer's folder once an hour, and reads what the member offers every 5 seconds, so a change made with `owc peer offer` is announced while the peer runs.
- A peer holds at most 100,000 announcements. At that limit it refuses announcements for peers it does not already hold.
- The announcements a peer holds are kept in `shared/announcements.log` in its folder, one change at a time, and checked again when it starts: one that no longer passes is dropped, and the log says so. A peer drops an announcement at once if its member is removed or its pass no longer validates against the accepted network record chain, for example after resolving a fork. Losing the admin role alone does not invalidate an approval: former admins remain in the network record, and their signatures still validate passes. See [admin](admin.md) and the [former admin](../glossary.md#former-admin) definition.

### Announcement log

A peer writes each announcement it keeps, and each it drops, at the end of a log file, so one change costs one short write however many announcements a peer holds. It saves on a worker of its own, at most once a second, the newest change of each peer since the last save, so saving the network record, the member list and the pass never waits behind announcements, and a slow disk holds at most one waiting change for each peer.

Reading the log back, for each peer the announcement with the highest number wins among the entries that decode, carry a valid signature and are filed under the peer inside them, whatever their order; a drop clears what came before it. An entry that does not check out is skipped and replaces nothing, and a torn end is cut off before anything is written after it.

The peer rewrites the log when its entry count exceeds twice the number of held announcements plus 1,000. It rewrites at most once a minute, and at startup only if that threshold is exceeded. A rewrite copies, for each peer, the entry with the highest number, as reading does, whatever order the saves came in. When the rewrite at start fails, the peer starts with what it read and rewrites at a later save.

It writes the new file beside the old one and opens it before putting it in the old one's place, and from that moment writes only to it, so a failure after the swap never sends a later change to a file that is no longer the log.

### Announcement size and cost

The largest honest announcement is about 1,060 bytes, with eight of the longest IPv6 addresses and the largest offer, or about 1,210 with four line holders of two addresses each, so an announcement may be at most 1,280 bytes. A real one is about half a kilobyte. At 100,000 announcements of the largest size, a peer holds about 300 MB in memory, each announcement both as it came and as read, and the log comes to at most about 280 MB before it is rewritten, plus what changes in a minute: at most what other peers may push, 1,638 announcements a second, about 140 MB. Of half a kilobyte each, it comes to about 130 MB in memory and 130 MB on disk.

### Announcement fingerprints

The announcements fall into 1,024 buckets by the first bits of their peer id. Each bucket has a fingerprint of the peer ids and numbers in it, worked out again only when something in it changed, and the fingerprint of the announcements is one fingerprint over the 1,024 fingerprints of the buckets. Hashing the buckets avoids the deliberate cancellation possible with a sum of individual announcement fingerprints.

At 100,000 announcements a bucket holds about a hundred, so after a change the fingerprint costs working out a fingerprint of a few kilobytes and one of 32 KB, at most once for each question, since it is kept until the next change. Peer ids a member chooses can crowd one bucket, and then a change in it costs a fingerprint of that bucket, up to a few megabytes.

### Announcement numbers

An announcement's number is the time on its peer's clock when it was signed, in milliseconds, or one more than the peer's last number when that is higher. A peer refuses an announcement whose number is more than a day ahead of its own clock. So a peer whose clock went back keeps counting up from its last number, and its announcements still win. One whose last number is more than a day ahead of its clock starts again from its clock; peers that hold its higher number keep that one until their clocks pass it. A peer whose clock is more than a day ahead has its announcements refused until its clock is put right.

## Resources a member offers

Hardware and bandwidth: storage, cores, memory, how much bandwidth a peer may use, and whether it has a browser it can use. And which sites the peer works on, as a site minimum (see [crawling](crawling.md)). The program works out the rest, such as how many sites the peer fetches at once. Time online is measured, not asked. A member can change any of it at any time, and the peer signs a new announcement. *(Decided: see decisions 40 and 41.)*

## Minimum contribution for queries

A peer answers queries only from a member who has a peer offering the network's minimum. The `peers` table names each peer's member, so any peer can check. Nothing checks, at first, that a peer delivers what it offers. *(Decided)*

## Limitations and possible remedies

These limitations are accepted (**Decided**). Remedies in the second column are possible future changes, not protections the network provides.

| Limitation | Existing response or possible remedy |
|---|---|
| In a network of machines that come and go, the reliable peers are only the best of those. Librarians vanish more often and crawls pause more. | None. The planned `owc stats` command shows where the line falls, and the admins bring in better machines. |
| More than a third of a shift's watchers can keep the list from changing, by publishing nothing. Doing it for longer than the kept shifts puts every peer in the place of one that was away, where half of its voices decide which later list it takes. | None. The list in force stays, and in a network with more reliable peers than watchers the next shift has other watchers, which they cannot choose. A peer cannot tell a long silence from being on the smaller side of a long cut, where taking the later list is right. |
| A network that stays split for days: the larger side's list comes to leave out the smaller side's peers and it picks new librarians, while the smaller side keeps its old list and, where it holds two of a site's three old librarians, goes on fetching that site. | A list that has not changed for a stated time stops counting, so the smaller side's librarians stop. |
| The first peer that a peer reaches after joining can hand it a false list of reliable peers and false earlier fixed lists, or leave announcements out. A peer that was away for longer than the kept shifts takes a later list that half of its voices name, so its first voices decide for it too. | None. It works from what it was handed until more than half of its voices name another list. |
| Two peers alone whose lists differ and are of the same age, both current or both older than the kept shifts, each count one voice for either list. So do the peers of a network of any size run by one member, as a lab is: for each, all the other machines are one voice against its own. | None. They stay apart until a peer of another member joins them or an owner restarts the list. |
| Every peer holds every peer's announcement. At a million peers that is about 500 MB on each. | Reliable peers hold all of them, and the others ask for the ones they need. |
| One member with many machines that are always on can take many of the places among the reliable peers. | Use different members for librarians and copies where enough are available; one member fills the remaining places in a small network. |
| Whoever gets hold of one of a member's machines has the member key, and is that member: crawl requests and queries in their name, and for an admin, approvals and removals. That includes a company the member rents a server from. | None. The member asks an admin to remove the old member id and approve a new one. For an admin, an owner takes the admin role away first. A stolen owner's key cannot be undone (see [admin](admin.md)). |
