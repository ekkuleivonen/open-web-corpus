---
topic: networking
summary: "How peers connect, and what others can see of you."
decisions: [37, 38, 42, 61, 64, 65, 66, 69, 72]
---

# Networking

How peers reach each other, and what each of your actions shows to whom. Everything goes directly from one peer to another.

## What others can see

A member has one **member id**, and each of their peers shows it. So inside the network, a member id and the network address of that member's peers are known together (decision 37). We do not claim anonymity. *(Decided)*

| Who | What they see of you |
|---|---|
| A site your peer fetches from | Your network address, and how the request presented itself. Not your member id, or which member asked for the crawl. A site may respond by blocking that address or by showing it more "prove you are human" checks, which also affects ordinary browsing from the same connection. |
| Your internet provider | That you run OWC, and which sites your peer fetches from. Not what your peer and other peers say to each other. |
| A peer that yours connects to | Your network address, beside your peer id and your member id. And what you send it: a crawl request if it is a librarian of that site's shelf, a query if it holds the data. |
| Any member, from the tables | Your member id, your crawl requests, and your peers with what they offer, what they fetched and the leases they took. Not your queries, which are in no table. And how to reach your peers, from their announcements: the network address of a peer that is open, and for one that is not, the open peers that hold its lines. |
| An admin or an owner | What any member sees, and your access request with the request's note, if you wrote one. |
| Someone outside the network | Nothing from the network. A peer answers only peers that show a pass, except for a newcomer's bounded access request and approval check for a network id. |

**Your network address.** Two kinds of onlooker learn it.

- **Sites always see it.** A fetch comes from the member's own connection, and nothing in the network changes that. A member who does not want their home address used runs their peer somewhere else, or behind a VPN of their own. Sites block such addresses more often, so those peers will fail more of their share.
- **Other peers see it too.** Peers connect directly, so every peer yours exchanges data with learns its network address, beside its peer id and its member id. An open peer's network address is also in its announcement, which every peer holds (decision 66). That shows which internet provider you use and roughly where you are, and that you run OWC. *(Decided: see decision 38.)*

**What passes between two peers is encrypted,** so the networks in between see that the two talk, and not what they say. *(Proposed)*

## How peers connect

**Directly.** Data moves straight from one peer to another, and nothing carries it in between. There are no relays. *(Decided: see decision 38.)*

**Callable first.** A home router lets a machine inside call out, and lets in only answers to something that went out. So by default nobody can call a peer at home. The program first tries to change that without the member doing anything: it asks the router to open a port, and where the connection gives the peer an address of its own (IPv6) it uses that. A peer that others can call is an **open peer**. `owc status` says whether this peer is open, and what to do if it is not. When the peer leaves the network, the program closes a port it opened. *(Decided)*

**An open line as the fallback.** A peer that cannot be made open calls out to a few open peers when it starts, and keeps those lines alive. If one drops, it calls another at once. It announces which peers it can be reached through. Others use such a line in three ways. *(Decided: the fallback and its three uses. Proposed: keeping 2 lines, renewing them periodically to hold the connection open, and announcing the active open peers through those open peers.)*

- To send the peer something small, such as a lease. The open peer enforces a small size cap and passes the message into the receiving peer's bounded inbox (with per-sender limits; Part 11 consumes incoming leases and requests). Because the open peer reports who sent a forwarded message, any record whose sender matters—such as a lease—must carry its own signature.
- To ask it to call back. This always works when the asker is open. The open peer forwards only addresses that match the asker's own connection address (so an asker on both IPv4 and IPv6 gets called back on the family it used to reach the open peer), and the receiving peer still checks every address before dialing.
- When neither side is open, to arrange a **simultaneous dial**: the open peer tells each peer the other's observed outside network address (requiring the same address family and one listening UDP socket per family on each peer), and both call at once so each router lets the other side in as its answer. Each peer validates the address and enforces rate limits before dialing, and a failed direct attempt returns a structured error so the caller can try another holder of the data.

**Work between peers.** Crawl work passes between two peers as [work requests](../glossary.md#work-request), straight from one to the other like everything else, over a connection that is already there or that was made directly, by a call-back or by a simultaneous dial. Every work request names the work it is about. *(Decided: see decisions 38 and 65.)* The details: *(Proposed)*

- One protocol carries them all, `/owc/work/1.0.0`. A work request and its answer each carry the ids of the work: its crawl request, its crawl and its lease, each only once it exists. Each also carries a kind, a small number, and a body that the network layer passes on without reading. What the kinds and bodies mean belongs to the crawling code that sends them. Each id is at most 64 bytes, and a body at most 1 MiB. A work request that breaks either is refused, and so is an answer, when the part of the program that gives it does.
- Only a peer that showed a valid membership pass may send one. A peer without one, a removed member's peer, and a connection made only to check reach are refused. Nothing a work request says is read, kept or written in the diary before its sender is known to be such a peer. When a member is removed, the work requests of its peers that are still waiting are dropped at once.
- The network layer hands each work request it takes to the part of the program that does crawl work, with the sender's peer id and member id, and sends back whatever answer comes. It never waits for that part: when nothing takes work requests, or too many are already waiting to be taken, it answers at once that the peer is busy. A work request that is dropped without an answer is also answered busy. That part is told when the asking peer is gone, so that it can drop the work request, and answering one that is gone costs nothing.
- An answer may take up to a minute, so that a peer can ask and wait, as when it watches a board (decision 64). At most 8 work requests from one peer, and 256 in all, wait on a peer at once, and any more are answered busy. A peer has at most 8 work requests out to one peer, and 256 in all, and is told at once that it is busy when it asks for more. The asking peer gives its own time limit; when it is reached, or the asker stops waiting for any other reason, the work request ends there and then. A work request has 10 seconds to arrive in full, and a connection carries at most 16 at once, in both directions together.
- **A connection stays open while work is under way.** A connection closes after a minute with nothing on it. A work request waiting for its answer is something on it, so a connection to a peer that is not open stays open while a work request waits on it, and for a minute after the last one. A peer that watches a board asks again as soon as it is answered, so its connection stays open for as long as it watches.

**A few neighbours.** A peer keeps a connection to a few peers, its **neighbours**, and what every peer holds is passed from neighbour to neighbour: announcements, watchers' notes and the map of shelves. In a network of ten thousand peers it reaches everyone in four or five steps, within seconds. Every other connection is made for a piece of work and closes about a minute after the last message on it. *(Decided: see decision 69.)*

- A peer picks its neighbours at random from the announcements it holds, lets one go every few minutes and picks another, and replaces a lost one at once. So a network that was split comes together again: each side still holds the other side's announcements, and before long a pick lands across the old split.
- A peer has as many neighbours as there are peers it can keep a connection to, up to its number, and a network of one peer has none (decision 72). An open peer's number is eight, and it accepts a stated number. A peer that is not open keeps its open lines, and the open peers that hold them are its neighbours. *(Proposed: the numbers.)*
- A peer passes news on as soon as it arrives, and now and then compares what it holds with a neighbour, so that a peer that was asleep catches up. *(Proposed)*

How neighbours are built: *(Proposed)*

- **Asking.** A peer asks another to be its neighbour over the same protocol as the rest of the shared state, `/owc/state/2.0.0`. An open peer accepts up to 32 peers that asked it. When it has 32 it answers that it is full, and the asker leaves that peer alone for the time between swaps and picks another. A peer that is not open accepts nobody.
- **Who is picked.** A peer picks among the peers whose announcement says they are open, and calls one of the addresses it names. It picks only once it knows it is open itself. While its reach is not known yet, it keeps the neighbours it has and picks no new ones. When it finds it is not open, it lets go of every neighbour it picked or accepted, and from then on the open peers that hold its lines are its neighbours.
- **Swapping.** An open peer lets one neighbour it picked go every 3 minutes, give or take a tenth, and picks another, as long as there is another to pick. The one let go is not picked again for that time.
- **Losing one.** A lost neighbour is replaced at once. A peer that could not be reached is tried again 2 seconds later at the earliest, and a peer that has not answered the ask within 10 seconds counts as not reached. So the two halves of a mended network find each other again within seconds.
- **Starting.** The first peer a peer reaches after it starts hands it every announcement it holds, before the newcomer is anyone's neighbour (decision 72). When no announcement names an open peer to pick, the peer asks the starting peers it is connected to, and calls them again every 2 seconds while it has no neighbour.
- **Comparing.** Every 15 seconds a peer compares a summary of what it holds with each neighbour it picked and each open peer that holds one of its lines, and at once with a neighbour it has just picked. The summary has the newest network record, a fingerprint of the removed list and a fingerprint of the announcements. The asking peer puts its own summary in the question, so when the two differ the other peer compares back, and news crosses both ways. The comparing is also what keeps a neighbour's connection open, so it is shorter than the idle time of a minute.
- **Catching up.** Where the fingerprints of the announcements differ, the peer asks for the peer id and number of every announcement the other holds, 1,024 at a time, and then for the ones that are newer than its own, 64 at a time. It asks for at most as many pages as 100,000 announcements fill, and pulls from one peer at a time only once. When the other peer answers that it is asked too often, the peer waits a second and asks again from where it was, so any number of announcements up to the limit is pulled to the end: 100,000 take about 9 minutes from one peer, at 32 questions in 10 seconds. A peer that has just joined counts itself caught up only once its first pull has ended; if the connection drops before that, it pulls again from the next peer it reaches.
- **Keeping them.** A peer writes each announcement it keeps, and each it drops, at the end of a log file, and rewrites the log with only the newest of each once the log has more than twice as many entries as the peer holds announcements, and a thousand more. So one change costs one short write however many announcements a peer holds. At 100,000 announcements of half a kilobyte the log comes to at most about 100 MB, and at 100,000 of the largest allowed, 4 KiB, about 800 MB. When a write fails, the peer says so in its diary and carries on with what it holds. The fingerprint of the announcements is the sum of a fingerprint of each, brought up to date as each one changes, so working it out costs nothing.
- **The number.** An announcement's number is the time on its peer's clock when it was signed, in milliseconds, or one more than the peer's last number when that is higher. A peer refuses an announcement whose number is more than a day ahead of its own clock. So a peer whose clock went back keeps counting up from its last number, and its announcements still win. One whose last number is more than a day ahead of its clock starts again from its clock; peers that hold its higher number keep that one until their clocks pass it. A peer whose clock is more than a day ahead has its announcements refused until its clock is put right.
- **Lines of a peer that is not open.** It makes its open lines first with open peers it is already connected to, then with its starting peers, and then with open peers picked at random from the announcements it holds. So a peer behind a home router comes to hold lines with open peers it was not given.
- **An admin answers for an approved member.** When a peer passes on the access request of a newcomer whose member an admin has already approved, the admin sends the approval back to that peer, so the newcomer is let in by whichever peer it reached, even one that was not anyone's neighbour when the approval was made.
- **Passing on.** As soon as a peer keeps a newer announcement, network record, removal or approval, it pushes it to every neighbour but the one it came from. One that is not newer than what it holds, or that fails its checks, is dropped and goes no further, so nothing goes round for ever. An access request still goes to every admin's peer this peer is connected to.
- **What one peer can make another do.** A push carries at most 64 things of each kind. A peer answers at most 32 questions about the shared state from one peer in 10 seconds, and 256 in all, and refuses the rest at once.

**Reaching a peer by its peer id.** A peer that needs another looks up the other's announcement. If it is open, the peer calls one of its addresses. If it is not, the peer goes through one of the open peers that hold its lines: it asks for a call-back when it is open itself, and for a simultaneous dial when it is not. A peer whose address changed signs a new announcement at once, so it is reached at its new address as soon as the announcement has been passed on. *(Proposed)* As it stands, the first push of that announcement can be lost on a connection the router has just dropped without a word, and then the next comparing brings it across, so in the test world it takes up to about 30 seconds rather than a few.

**When two peers cannot connect,** whoever wanted the data gets it from another holder. *(Decided)* For that to work, one copy of every part sits on an open peer, where one is willing to hold it. A reliable peer is not always open, so this is a rule of its own for where copies go (see [storage](storage.md)). *(Decided: see decision 42.)*

**How a peer can be reached.** Each peer finds out its [reach](../glossary.md#reach) soon after it starts, re-checks it periodically, and announces it so the network knows which pairs are worth trying. *(Decided: finding it out and announcing it. Proposed: the kinds below, the two-observer and probe mechanics, and how they are announced.)*

| Kind | What it means | Connects directly with |
|---|---|---|
| Open | Others can call it on at least one verified external network address (IPv4 or IPv6). | Every peer |
| Easy | Not open. Two or more observers on distinct network addresses see the same outside network address for it. Most home routers are this kind. | Open peers, and most easy ones |
| Hard | Not open. Two or more observers on distinct network addresses see different outside network addresses (different ports or IPs) for it. Mobile networks, and providers that share addresses dynamically across destinations, are this kind. | Open peers |
| Closed | Not open, and not yet classified as `easy` or `hard` (for example, fewer than two distinct-address observers are connected, or a family has more than one listening socket). Shown locally by `owc status` and used as the conservative wire default when an open-line registration omits or sends an unknown reach; a line lookup with no holders defaults to `unknown`. | Open peers |

**Finding out and re-checking.**

- **Inbound verification.** A peer asks connected observers over `/owc/probe/1.0.0`, pinned to a connection of the candidate's IP family, to dial back on a fresh ephemeral UDP port (`/owc/probe-dialback/1.0.0`) carrying a random nonce. The probed peer accepts the check only on a fresh inbound connection established after the probe began, and excludes dedicated probe connections from peer counts, open lines, call-backs and NAT classification.
- **Same-IP reflection mitigation.** A verifier refuses any probe whose target IP does not match the requester's own connection IP (without sending a single UDP packet), enforces per-caller and global probe rate limits plus a cap on pending probes, and keeps the public-address dial gate as defense in depth.
- **Two-observer classification.** When inbound checks fail for an IP family with one listening socket, the peer compares the outside network addresses reported by normal outbound connections in the same observation generation, deduplicated by peer id and observer IP. Two or more distinct observer IPs reporting the same outside socket address classify that family as `easy`; any disagreement classifies it as `hard`.
- **Address-restricted filtering caveat.** Dialing back from a fresh ephemeral port defeats port-restricted NAT conntrack entries, but does not defeat an address-restricted firewall that allows unsolicited packets from any port on an observer IP the peer already contacted. Stronger verification would require a third-party verifier IP the peer has never contacted, which is deferred until seen in real networks. Likewise, distinct observer IPs provide measurement diversity rather than protection against a dishonest operator.
- **Telling neighbours what they look like.** Every time a peer compares with its neighbours, it also tells each neighbour and each peer whose line it holds which network address it sees that peer at. A connection can live through a change of the router's address, and without this the peer would never see its new outside address on it. Only those connections are told, because they stay open anyway: a message on a connection made for a piece of work would keep it from closing. For the same reason, a re-check of an address already checked asks only a neighbour or a peer holding or keeping a line; only the first check of a new address may ask whichever peer this peer is connected to. *(Proposed)*
- **Periodic re-checks and silent router reboot recovery.** Verified addresses are re-checked periodically across rotating observers. A single unreachable result triggers a fast confirmation retry; two consecutive unreachable results withdraw the external address (while inconclusive outcomes such as observer disconnect, path mismatch or overload never demote `open`). When an open peer loses `open`, it notifies any peer whose line it held so those peers fail over at once. If a router reboots silently and drops its UPnP mapping, withdrawing the mapped IPv4 candidate triggers serialized, generation-tagged UPnP rediscovery and remapping (even if IPv6 remains `open`), and `owc peer stop` removes the recovered mapping cleanly. Failed candidates are also re-checked periodically so manual port forwarding or a newly opened firewall promotes a peer to `open`.
- **Announcing reach.** A peer that is not open carries its current reach on its open-line registrations, and its open peers return that reach on line lookups. Every peer also puts how to reach it in its announcement, which every peer holds (decision 66): its network addresses if it is open, or the open peers that hold its lines if it is not, and its reach.

**A changed address.** Many home connections get a new network address now and then. When the same observer reports a changed outside IP, the peer starts a new observation generation (so old and new addresses are never mixed, unlike pooled-IP carrier NAT where different observers see different IPs), re-checks its candidates at once, triggers UPnP rediscovery when enabled, and re-establishes any dropped open lines under the same peer id and membership pass.

**Starting.** A new peer needs the address of at least one open peer. The program ships with a list, and every peer remembers many others it has seen, so the list matters only the first time a peer starts. *(Proposed)* Once a peer has its membership pass, the first peer it reaches hands it what every peer holds, or says where to get it: the admins' ids and the removed list, the announcements, the list of reliable peers and the ranking in force, the watchers' notes of the last few shifts, and the map of shelves. A peer that comes back after a long time is handed the same. It picks its neighbours from those announcements. *(Decided: see decisions 61, 69 and 72.)*

**Nothing should depend on machines the project runs.** A member who leaves a machine on at home, behind a router that opens a port, runs an open peer on a home connection. Enough of those can carry a network. A small network may have too few, so at first some open peers are the project's own. *(Proposed)*

The transport uses libp2p over QUIC (with identify and ping) together with OWC's own router port-mapping, connection-aware reachability probe, open-line and work protocols.

## What a network watches

Four numbers say how well direct connections are working. They are not a test to pass once. Any live network wants to know them, and how they change as members come and go. The lab is only the first place they are read, with peers behind imitation home routers of each kind. *(Proposed)*

1. **How many peers are open, easy and hard.** This shows how often the program managed to make a peer open, and how often the fallback is needed.
2. **How often two peers that are not open connect directly,** on the first try and after retries, and how long it takes.
3. **How many tries a read or a copy needs** before it finds a holder that answers.
4. **How much traffic lands on the open peers.** This decides how many of them a network needs.

The first is in the `peers` table, because peers announce how they can be reached. How the other three are recorded, so that a query can read them like everything else, is not designed yet. A command such as `owc stats --24h` would show all four for a stretch of time.

The lab can say what each mix of open, easy and hard peers costs. It cannot say what the mix will be among real members.

## Weaknesses accepted on purpose

Named, and not built against until they are seen. *(Decided)*

| Weakness | What we would do if it is misused |
|---|---|
| A member can learn the network address behind any member id: from the announcement of a peer that is open, or by having their peer connect to one that is not. | Give peers an id of their own that nobody can tie to the member id, and pass what a member does through other peers. An earlier version of the design did this (decisions 37 and 39). |
| An open peer on a home connection has a public address that others depend on. Someone with a grudge can flood it, and take the household's connection down with it. | Say so before a peer becomes open, and let a member keep theirs closed. |
| One member can make as many peers with valid passes as they like, and so fill the 100,000 announcements a peer holds, after which a new peer's announcement is refused. | Count announcements per member as well, and give each member a share. |
| One member with many peers can take every place for waiting work on a peer: 32 peers with 8 work requests each fill the 256, and every other peer is answered busy. In a lab one member runs every peer, so a limit per member would get in the way there. | Count waiting work requests per member as well as per peer, and give each member an equal share of the 256. |
