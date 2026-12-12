---
topic: networking
summary: "How peers connect, and what others can see of you."
decisions: [37, 38, 42, 61, 64, 65, 66, 69, 72, 77]
---

# Networking

Peers use direct connections for data and work. Open peers also forward small messages and arrange direct connections for peers behind routers. This document describes the design; **Decided**, **Proposed** and **Open** mark how settled a choice is.

## What others can see

A member has one **member id**, and each of their peers shows it. So inside the network, a member id and the network address of that member's peers are known together (decision 37). We do not claim anonymity. *(Decided)*

| Who | What they see of you |
|---|---|
| A site your peer fetches from | Your network address, and how the request presented itself. Not your member id, or which member asked for the crawl. A site may respond by blocking that address or by showing it more "prove you are human" checks, which also affects ordinary browsing from the same connection. |
| Your internet provider | That you run OWC, and which sites your peer fetches from. Not what your peer and other peers say to each other. |
| A peer that yours connects to | Your network address, beside your peer id and your member id. And what you send it: a crawl request if it is a librarian of that site's shelf, a query if it holds the data. |
| Any member, from the tables | Your member id, your crawl requests, and your peers with what they offer, what they fetched and the leases they took. Not your queries, which are in no table. And how to reach your peers, from their announcements: the network address of a peer that is open, and for one that is not, the open peers that hold its lines. |
| An admin or an owner | What any member sees, and your access request with the request's note, if you wrote one. |
| Someone outside the network | No authenticated shared state or work answers without a valid pass. A newcomer can make a bounded access request and approval check for a network id. Public addresses and observable connection traffic still reveal that a peer is running. |

**Your network address.** Two kinds of onlooker learn it.

- **Sites always see it.** A fetch comes from the member's own connection, and nothing in the network changes that. A member who does not want their home address used runs their peer somewhere else, or behind a VPN of their own. Sites block such addresses more often, so those peers will fail more of their share.
- **Other peers see it too.** Peers connect directly, so every peer yours exchanges data with learns its network address, beside its peer id and its member id. An open peer's network address is also in its announcement, which every peer holds (decision 66). That shows which internet provider you use and roughly where you are, and that you run OWC. *(Decided: see decision 38.)*

**What passes between two peers is encrypted,** so the networks in between see that the two talk, and not what they say. *(Proposed)*

## How peers connect

**Directly.** Corpus data and work requests move over direct connections. Open lines forward small messages and connection setup requests, rather than carrying corpus transfers. *(Decided: see decision 38.)*

## Making a peer open

A home router lets a machine inside call out, and lets in only answers to something that went out. So by default nobody can call a peer at home. The program first tries to change that without the member doing anything: it asks the router to open a port, and where the connection gives the peer an address of its own (IPv6) it uses that. A peer that others can call is an **open peer**. `owc status` says whether this peer is open, and what to do if it is not. When the peer leaves the network, the program closes a port it opened. *(Decided)*

## Open lines

A peer that cannot be made open calls out to a few open peers when it starts, and keeps those lines alive. If one drops, it calls another at once. It announces which peers it can be reached through. Others use such a line in three ways. *(Decided: the fallback and its three uses. Proposed: keeping 2 lines, renewing them periodically to hold the connection open, and announcing the active open peers through those open peers.)*

- To send the peer something small, such as a lease. The open peer enforces a small size cap and passes the message into the receiving peer's bounded inbox (with per-sender limits; the [crawling code](crawling.md) consumes incoming leases and requests). Because the open peer reports who sent a forwarded message, any record whose sender matters, such as a lease, must carry its own signature.
- To ask it to call back. An open asker can receive the direct call-back; this still depends on the peers and connection remaining available. The open peer forwards only addresses that match the asker's own connection address (so an asker on both IPv4 and IPv6 gets called back on the family it used to reach the open peer), and the receiving peer still checks every address before dialling.
- When neither side is open, to arrange a **simultaneous dial**: the open peer tells each peer the other's observed outside network address (requiring the same address family and one listening UDP socket per family on each peer), and both call at once so each router lets the other side in as its answer. Each peer validates the address and enforces rate limits before dialling, and a failed direct attempt returns a structured error so the caller can try another holder of the data.

## Work requests

Crawl work passes between two peers as [work requests](../glossary.md#work-request), straight from one to the other like everything else, over a connection that is already there or that was made directly, by a call-back or by a simultaneous dial. Every work request names the work it is about. *(Decided: see decisions 38 and 65.)* The details: *(Proposed)*

- One protocol carries them all, `/owc/work/1.0.0`. A work request and its answer each carry the ids of the work: its crawl request, its crawl and its lease, each only once it exists. Each also carries a kind, a small number, and a body that the network layer passes on without reading. What the kinds and bodies mean belongs to the crawling code that sends them. Each id is at most 64 bytes, and a body at most 1 MiB. A work request that breaks either is refused, and so is an answer, when the part of the program that gives it does.
- Only a peer that showed a valid membership pass may send one. A peer without one, a removed member's peer, and a [dial-back](../glossary.md#dial-back) are refused. Nothing a work request says is read, kept or written in the diary before its sender is known to be such a peer. When a member is removed, the work requests of its peers that are still waiting are dropped at once.
- The network layer hands each work request it takes to the part of the program that does crawl work, with the sender's peer id and member id, and sends back whatever answer comes. It never waits for that part: when nothing takes work requests, or too many are already waiting to be taken, it answers at once that the peer is busy. A work request that is dropped without an answer is also answered busy. That part is told when the asking peer is gone, so that it can drop the work request, and answering one that is gone costs nothing.
- An answer may take up to a minute, so that a peer can ask and wait, as when it watches a board (decision 64). At most 8 work requests from one peer, and 256 in all, wait on a peer at once, and any more are answered busy. A peer has at most 8 work requests out to one peer, and 256 in all, and is told at once that it is busy when it asks for more. The asking peer gives its own time limit; when it is reached, or the asker stops waiting for any other reason, the work request ends there and then. A work request has 10 seconds to arrive in full, and a connection carries at most 16 at once, in both directions together.
- **A connection stays open while work is under way.** A connection closes after a minute with nothing on it. A work request waiting for its answer is something on it, so a connection to a peer that is not open stays open while a work request waits on it, and for a minute after the last one. A peer that watches a board asks again as soon as it is answered, so its connection stays open for as long as it watches.

## Neighbours and discovery

A peer keeps a connection to a few peers, its **neighbours**, and what every peer holds is passed from neighbour to neighbour: announcements, watchers' notes and the map of shelves. Decision 69 estimates four or five forwarding steps in a network of ten thousand peers. Delivery time depends on connections and catch-up; this is not a deadline. Every other connection is made for a piece of work and closes about a minute after the last message on it. *(Decided: see decision 69.)*

- A peer picks its neighbours at random from the announcements it holds, lets one go every few minutes and picks another, and replaces a lost one at once. If each side still holds announcements from the other side, a random pick can cross a healed split. Retry delays and neighbour swaps affect how soon this happens; see [failed addresses](#failed-addresses).
- A peer has as many neighbours as there are peers it can keep a connection to, up to its number, and a network of one peer has none (decision 72). An open peer's number is eight, and it accepts a stated number. A peer that is not open keeps its open lines, and the open peers that hold them are its neighbours. *(Proposed: the numbers.)*
- A peer passes news on as soon as it arrives, and now and then compares what it holds with a neighbour, so that a peer that was asleep catches up. *(Proposed)*

Announcement validation, numbering, storage and size limits are specified in [peers](peers.md#announcements).

The following neighbour and shared-state mechanics are **Proposed**.

### Asking

Peers request a neighbour relationship over `/owc/state/3.0.0`. The response depends on the recipient’s reach:

| Recipient | Response | Caller action |
|---|---|---|
| Open with fewer than 32 accepted neighbours | Accept | Count it as picked if a slot remains; otherwise let go immediately |
| Full or not open | Full | Skip it for one swap interval and pick another |
| Reach unknown | Not yet known | Retry after 2 seconds |

### One neighbour relationship per pair

A pair uses one slot per side, picked on one side and accepted on the other. Never pick an accepted neighbour. A return request does not reclassify a picked neighbour. If requests cross, the smaller peer id counts as the picker.

Letting go ends the relationship. Both sides wait one swap interval before picking each other again. Delivery is not guaranteed.

### Confirming neighbour relationships

Every shared-state request reports whether the sender counts the recipient as a neighbour. Replies do the same, including rate refusals and paginated replies, except replies to requests that change the relationship (pick or let go).

Compare state with picked neighbours every 15 seconds. End a relationship after four rounds without confirmation, or immediately on a negative report. Always accept a let-go, even if delayed or over the rate limit.

### Who is picked

Neighbours, open lines and calls by peer id all require a public IPv4 or IPv6 address with a UDP port and QUIC. Reject host names, private addresses and TCP addresses.

Maintain a pool of eligible open peers as announcements change. An open peer picks randomly without scanning all announcements. While reach is unknown, keep existing neighbours without picking more. A peer found not to be open drops both picked and accepted neighbours and uses its open-line holders instead.

### Swapping

An open peer whose places are all full lets one neighbour it picked go every 3 minutes, give or take a tenth, and picks another, as long as there is another to pick. The one let go is not picked again for that time. With a free place it lets nobody go: it just picks.

### Losing one

A lost neighbour is replaced at once, from the peers that are not resting. A peer that cannot be connected to within 10 seconds counts as not reached. Once the ask is sent, the asker waits for the answer as long as an answer can take, 10 seconds from sending. When the answer does not come, or comes after the asker stopped waiting for it, the other peer may have said yes, so the asker lets it go, whatever else ties them.

When the answer failed to come on a connection that is still open, the asker leaves that peer alone only for the rest of a failed call, 2 seconds and up to as long again at random, so two peers whose asks crossed are not without a neighbour for the time between swaps, and do not ask each other at the same moment again.

### Failed addresses

A peer calls an announced address once. When the call fails, it leaves that announcement alone until it holds another one of that peer, or for 30 seconds, then a minute, twice as long with each failure, up to 6 hours. It counts a failure against the announcement the call was made for, and only while it still holds that one, so a call to an old address does not rest a newer announcement that was never tried.

It counts the failures only of an announcement that says the peer is open at an address it may call, and keeps counting them until it holds another announcement of that peer, a call to it succeeds or its announcement is dropped, so it keeps one count for each announcement it holds at most. Every rest ends, whether this peer is open or not. And it calls any one network address at most 8 times a minute, whichever announcements name it.

The rest and the limit hold for every call made because of an announcement: to pick a neighbour, to make an open line, and to reach a peer by its peer id. The limit also holds for the addresses of the open peers that hold a line, when a peer reaches a peer that is not open by its peer id, and is counted when the call is made: looking a peer up calls nobody and counts nothing.

So two halves of a mended network find each other again when a rest ends or a newer announcement crosses: within about a minute after a short split, where peers have free places. Where every place is full, a pick across the old split waits for a swap, about three minutes, and lands across by chance. After a long split the rests have grown, and it can take hours.

### Starting

The first peer a peer reaches after it starts hands it every announcement it holds, before the newcomer is anyone's neighbour (decision 72). While a peer has no neighbour, it asks the starting peers it is connected to, whatever calls to announced peers are still under way, as long as its picked neighbours and the asks it has sent leave a place, and every 2 seconds calls the starting peers it is not connected to. A peer that keeps no neighbours does neither.

### Comparing

Every 15 seconds a peer compares a summary of what it holds with each neighbour it picked and each open peer that holds one of its lines, and at once with a neighbour it has just picked. The summary has the newest network record, a fingerprint of the removed list, a fingerprint of the member list, and fingerprints of access requests, announcements and watcher notes. It also includes the last fixed list of reliable peers and when it was worked out, the restart list and the retained fixed lists (see [peers](peers.md#list-of-reliable-peers)).

The asking peer puts its own summary in the question, so when the two differ the other peer compares back, and news crosses both ways: also when the member lists differ and the other peer holds one, or the access requests differ and both peers are admins'. Only admins' peers ask each other for access requests. A pull of announcements under way does not stop a peer comparing with that neighbour.

The comparing is also what keeps a neighbour's connection open, so it is shorter than the idle time of a minute.

### Catching up

Where the fingerprints of the announcements differ, the peer asks for the peer id and number of every announcement the other holds, 1,024 at a time, and then for the ones that are newer than its own, 64 at a time. It asks for at most as many pages as 100,000 announcements fill, and pulls from one peer at a time only once. When the other peer answers that it is asked too often, the peer waits a second and asks again from where it was, so any number of announcements up to the limit is pulled to the end: 100,000 take about 9 minutes from one peer, at 32 questions in 10 seconds.

When it is told that more than 10 times in a row, or the pull fails in any other way, the pull ends, and the peer leaves that peer's announcements alone for 2 seconds, then twice as long with each failure, up to 10 minutes. A peer that has just joined counts itself caught up only once its first pull has ended; if it fails before that, it pulls again from another peer it is connected to, or from the same one once its rest ends.

### Lines of a peer that is not open

It makes its open lines first with open peers it is already connected to, then with its starting peers, and then with open peers picked at random from the announcements it holds. So a peer behind a home router comes to hold lines with open peers it was not given.

### An admin answers for an approved member

When a peer passes on the access request of a newcomer whose member an admin has already approved, the admin sends the approval back to that peer, so the newcomer is let in by whichever peer it reached, even one that was not anyone's neighbour when the approval was made.

### Passing on

As soon as a peer keeps a newer announcement, network record, removal or approval, it pushes it to every neighbour but the one it came from. One that is not newer than what it holds, or that fails its checks, is dropped and goes no further, so nothing goes round for ever. An access request still goes to every admin's peer this peer is connected to.

### What one peer can make another do

A push carries at most 64 things of each kind. A peer answers at most 32 questions about the shared state from one peer in 10 seconds, and 256 in all, and refuses the rest at once. A let-go is not counted.

## Neighbour invariants

Whatever happens, in whatever order: asks that cross, answers that come late or never, peers letting go, a peer's reach changing, announcements replaced, forgotten or replaced by a lower number after a fork, calls that fail and members removed. *(Proposed)*

- Two peers are neighbours on both sides or on neither once the messages between them have arrived. Where a message was lost, a tie that only one side holds ends within four rounds of comparing after the last message between them that said otherwise arrived: a minute, and as long again as a message can take on its way.
- A peer never has more picked neighbours than its number, nor more accepted ones than it accepts, and no peer is both.
- A peer is among those it may pick exactly when the announcement it holds of it says it is open at an address it may call, and it is not resting after a failed call.
- Every rest ends.
- A failure count belongs to the announcement this peer holds, and nothing a peer keeps for picking refers to a peer whose announcement it no longer holds.

The neighbour model tests these invariants after each step of a seeded random run, including reordered and lost asks, answers, let-go messages and comparisons.

## Reaching a named peer

A peer that needs another looks up the other's announcement. If the target is open, the caller tries its announced addresses. Otherwise the caller contacts one of the target’s line holders. An open caller asks the target to call back; a caller that is not open asks for simultaneous dial. A peer whose address changed signs a new announcement as soon as it sees its new address, so it is reached there once the announcement has been passed on.

It sees the new address when a neighbour next tells it, at the next comparing, within 15 seconds. The first push of the new announcement can be lost on a connection the router has just dropped without a word, and then the next comparing brings it across, so in the test world others hold it within about 30 seconds. *(Proposed: the times.)*

**When two peers cannot connect,** whoever wanted the data gets it from another holder. *(Decided)* For that to work, one copy of every part sits on an open peer, where one is willing to hold it. A reliable peer is not always open, so this is a rule of its own for where copies go (see [storage](storage.md)). *(Decided: see decision 42.)*

## Reach classification

Each peer finds out its [reach](../glossary.md#reach) soon after it starts, re-checks it periodically, and announces it so the network knows which pairs are worth trying. *(Decided: finding it out and announcing it. Proposed: the kinds below, the two-observer and probe mechanics, and how they are announced.)*

| Kind | What it means | Direct connections to try |
|---|---|---|
| Open | Others can call it on at least one verified external network address (IPv4 or IPv6). | Every peer |
| Easy | Not open. Two or more observers on distinct network addresses see the same outside network address for it. Most home routers are this kind. | Open peers, and most easy ones |
| Hard | Not open. Two or more observers on distinct network addresses see different outside network addresses (different ports or IPs) for it. Mobile networks, and providers that share addresses dynamically across destinations, are this kind. | Open peers |
| Closed | Not open, and not yet classified as `easy` or `hard` (for example, fewer than two distinct-address observers are connected, or a family has more than one listening socket). Shown locally by `owc status` and used as the conservative wire default when an open-line registration omits or sends an unknown reach; a line lookup with no holders defaults to `unknown`. | Open peers |

## Checking reach

These probe and re-check mechanics are **Proposed**. They measure reachability; observer diversity does not prove an operator honest.

### Inbound verification

A peer asks connected observers over `/owc/probe/1.0.0`, pinned to a connection of the candidate's IP family, for a [dial-back](../glossary.md#dial-back) carrying a random nonce. The observer makes it under a key made for that one dial-back, from a fresh ephemeral UDP port, sends the nonce on `/owc/probe-dialback/1.0.0`, waits for the answer and drops the key. The probed peer accepts the check only on a fresh inbound connection established after the probe began, and matches it by its nonce, not by the peer id it comes from. Under the observer's own peer id the dial-back would be a second connection between the two peers, and requests between them could go over it and be lost when it closes (decision 77). A dial-back's peer id never shows a membership pass, so it is refused everything but delivering its nonce, and never counts as a peer, an open line, a call-back or an observer for NAT classification. A connection carries one nonce at most: further dial-back streams on it are refused, and a nonce no check waits for closes the connection at once. An observer that stops ends its dial-backs before it has stopped.

### Same-IP reflection mitigation

A verifier refuses any probe whose target IP does not match the requester's own connection IP (without sending a single UDP packet), enforces per-caller and global probe rate limits plus a cap on pending probes, and keeps the public-address dial gate as an additional check.

### Two-observer classification

When inbound checks fail for an IP family with one listening socket, the peer compares the outside network addresses reported by normal outbound connections that count in the current observation generation (see [Address changes](#address-changes)), deduplicated by peer id and observer IP. Two or more distinct observer IPs reporting the same outside socket address classify that family as `easy`; any disagreement classifies it as `hard`.

### Address-restricted filtering caveat

Dialling back from a fresh ephemeral port defeats port-restricted NAT conntrack entries, but does not defeat an address-restricted firewall that allows unsolicited packets from any port on an observer IP the peer already contacted. Stronger verification would require a third-party verifier IP the peer has never contacted, which is deferred until seen in real networks. Likewise, distinct observer IPs provide measurement diversity rather than protection against a dishonest operator.

### Reporting observed addresses

During each shared-state comparison, a peer reports the network address it sees for each neighbour and each peer whose line it holds. These connections already stay open. Reporting on a work connection would keep it alive beyond its idle timeout.

To re-check an existing address, the peer asks only a neighbour or a peer holding or keeping a line in that address family. If none is connected, it waits. For the first check of a new address it can ask any connected peer.

The receiving peer handles reports according to who chose the connection:

| Reporter and connection | What the receiving peer does |
|---|---|
| A peer the receiver called, or a neighbour or line holder the receiver chose, on a connection either side made | Compares the report with that reporter’s previous report. A changed IP can start a new observation generation, as [Address changes](#address-changes) describes; a changed port alone does not. A new address is checked, including when only the port changed. |
| A peer that chose the receiver, on a connection that reporter made | Adds a candidate at most once a minute per reporter, and only if one of the eight places for observed addresses is free. The report cannot withdraw an address, cancel a check, start a generation, trigger router discovery or displace another candidate. The candidate is announced only after verification. |

The receiver keeps the last report for each peer it called or chose, separately for each address family, even across reconnections. These entries remain until the receiver stops, so memory grows with the number of peers it calls or chooses. For a reporter that chose the receiver, it keeps only the time of the last candidate addition, and only while connected.

A dishonest reporter that supplies a false address and then verifies it can still cause that address to be announced. Distinct observer addresses do not prevent this. The mechanics above are **Proposed**; stronger verification remains a possible future remedy.

### Periodic re-checks and silent router reboot recovery

Verified addresses are re-checked periodically across rotating observers. A single unreachable result triggers a fast confirmation retry; two consecutive unreachable results withdraw the external address (while inconclusive outcomes such as observer disconnect, path mismatch or overload never demote `open`). When an open peer loses `open`, it notifies any peer whose line it held so those peers fail over at once. If a router reboots silently and drops its UPnP mapping, withdrawing the mapped IPv4 candidate triggers serialized, generation-tagged UPnP rediscovery and remapping (even if IPv6 remains `open`), and `owc peer stop` removes the recovered mapping cleanly. Failed candidates are also re-checked periodically so manual port forwarding or a newly opened firewall promotes a peer to `open`.

### Announcing reach

A peer that is not open carries its current reach on its open-line registrations, and its open peers return that reach on line lookups. Every peer also puts how to reach it in its announcement, which every peer holds (decision 66): its network addresses if it is open, or the open peers that hold its lines if it is not, and its reach.

## Address changes

Many home connections get a new network address now and then. An observer sees a connection's outside address when the connection is made, and repeats that same address in every report on that connection for as long as it lasts. So a report tells what the address was when its connection was made, however late the report arrives. Each outbound connection remembers when it was made, and each observation generation, kept separately for each address family, starts at a moment.

A peer starts a new observation generation when a peer it called or chose reports an outside IP different from the one it reported before, on a connection made since the current generation started, and the IP is not the one that started the current generation. The new generation starts at the moment that connection was made. A report counts towards the peer's reach when its connection was made since the generation started, or when it names the generation's IP and its connection was made since the generation before it started: such a connection was made after the change, before any report showed it. Reports on older connections are left out, whatever they say and however often they are repeated, so old and new addresses are never mixed, and an older connection cannot start a generation. Fresh connections that see different addresses still all count, as with pooled-IP carrier NAT, where different observers see different IPs, and make the peer `hard`. A second observer that reports the same new IP joins the generation and does not start another. Opening or closing a listening socket also starts a generation, at that moment.

Starting a generation re-checks the peer's candidates at once, cancels checks in progress, and triggers UPnP rediscovery when enabled, at most once every 5 seconds for each address family. A change within those 5 seconds still starts its generation, so the change after it is seen as a change. The peer re-establishes any dropped open lines under the same peer id and membership pass.

## Starting and returning

A joining peer needs an open peer’s address. A bundled list would help on first use; returning peers remember previous contacts. *(Proposed)*

After checking the membership pass, the first contact supplies the [state every peer needs](peers.md#state-held-by-each-peer) or identifies sources for it. A peer returning after a long absence follows the same procedure. Announcements supply the initial neighbour pool. *(Decided: see decisions 61, 69 and 72.)*

## Open peers in a small network

A member who leaves a machine on at home, behind a router that opens a port, runs an open peer on a home connection. Enough of those can carry a network. A small network may have too few, so at first some open peers are the project's own. *(Proposed)*

The transport uses libp2p over QUIC (with identify and ping) together with OWC's own router port-mapping, connection-aware reachability probe, open-line and work protocols.

## What a network watches

Four numbers say how well direct connections are working. They are not a test to pass once. Any live network wants to know them, and how they change as members come and go. The lab is only the first place they are read, with peers behind imitation home routers of each kind. *(Proposed)*

1. **How many peers are open, easy and hard.** This shows how often the program managed to make a peer open, and how often the fallback is needed.
2. **How often two peers that are not open connect directly,** on the first try and after retries, and how long it takes.
3. **How many tries a read or a copy needs** before it finds a holder that answers.
4. **How much traffic lands on the open peers.** This decides how many of them a network needs.

The first is in the `peers` table, because peers announce how they can be reached. How the other three are recorded, so that a query can read them like everything else, is not designed yet. A command such as `owc stats --24h` would show all four for a stretch of time.

The lab can say what each mix of open, easy and hard peers costs. It cannot say what the mix will be among real members.

## Limitations and possible remedies

These limitations are accepted (**Decided**). The second column names possible future remedies; none is a protection today.

| Limitation | Possible future remedy |
|---|---|
| A member can learn the network address behind any member id: from the announcement of a peer that is open, or by having their peer connect to one that is not. | Give peers an id of their own that nobody can tie to the member id, and pass what a member does through other peers. An earlier version of the design did this (decisions 37 and 39). |
| An open peer on a home connection has a public address that others depend on. Someone with a grudge can flood it, and take the household's connection down with it. | Say so before a peer becomes open, and let a member keep theirs closed. |
| One member can make as many peers with valid passes as they like, and so fill the 100,000 announcements a peer holds, after which a new peer's announcement is refused. | Count announcements per member as well, and give each member a share. |
| A member can announce many peers as open at someone else's address, and honest peers call that address when they pick neighbours. Each peer tries each such announcement once, then again after 30 seconds, a minute and so on, and calls any one address at most 8 times a minute. | Prefer peers the reliable peer list counts as open, then peers no watcher has seen. A watcher must connect at an address in the peer’s announcement to count it as open. |
| One member with 32 peers can hold every place an open peer has for accepted neighbours for ever, since a peer changes only the neighbours it picked. In a lab one member runs every peer, so a limit per member would get in the way there (decision 72). | Let an open peer let an accepted neighbour go now and then too, as it does a picked one. |
| One member with many peers can take every place for waiting work on a peer: 32 peers with 8 work requests each fill the 256, and every other peer is answered busy. In a lab one member runs every peer, so a limit per member would get in the way there. | Count waiting work requests per member as well as per peer, and give each member an equal share of the 256. |
