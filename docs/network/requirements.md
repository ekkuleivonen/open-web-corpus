# What the network must do

*The network is being designed again from this page ([decision 78](../decisions/078-the-network-starts-again.md)). It says what the network must achieve, not how. A design is judged against it. Each line links the decision it comes from where that decision still stands.*

The network shares the work of collecting, keeping and querying the public web among its members' peers. One peer on its own already crawls, stores and queries; everything here is about many peers doing that together.

## Who takes part

- Anyone can start a network, and becomes its first owner ([decision 52](../decisions/052-an-admin-approves-every-member.md)).
- An admin approves every member. Admins approve and remove members, remove content and make other admins. Only an owner changes a network's settings, takes the admin role away or makes another owner. An owner can step down only while another owner remains ([decision 17](../decisions/017-admins-and-owners.md)).
- Admins are trusted with as little as possible. Nothing the network needs to keep running depends on an admin or an owner doing a chore.
- A member has one identity of their own, separate from their peers, and can run several peers. Every peer belongs to one member and one network. Whatever a member does can be traced to that member, and nobody can act in another member's name.
- A member's peers do every kind of work the network asks of them. The one choice a member has is which sites their peers work on, through a site minimum ([decision 4](../decisions/004-in-or-out.md), [decision 41](../decisions/041-site-minimums.md)).
- Work is shared by default: nobody asks for it, and nobody queries without offering the network's minimum ([decision 6](../decisions/006-shared-by-default.md)).
- A member who disagrees with a network's rules can leave, or start another network.
- Before joining, a member is told what others will see of them and their peer.

## The shape of the network

- **No central server.** Every role is held by members' peers. The network keeps working when any one peer, including the first, is gone.
- **Peers are ordinary computers.** Servers, home computers behind home routers, and laptops that sleep and move all take part. Work that needs a peer to stay online goes to peers with the best record of staying online.
- **One peer is a whole network.** As peers join, roles, data and work spread among them by themselves. Where there are fewer peers than a rule asks for, the network has what there is. No rule exists only for small networks ([decision 3](../decisions/003-one-product-the-network.md), [decision 72](../decisions/072-a-network-grows-from-one-peer.md)).
- **Peers come and go.** They join, leave, sleep, change address, and get cut off and come back, at any time and in any number. The network grows and shrinks without anyone stepping in.
- **The network can see itself.** Every peer can tell who is in the network, how each peer can be reached, and how much each peer has been available, without trusting any one peer's word for it.

## What the network knows about each peer

Each fact is marked by who can vouch for it. A design may add facts, but needs a reason for each.

| Fact | Vouched for by |
|---|---|
| Peer id, and the member it belongs to | Signature |
| Software version and platform | The peer's own word |
| How it can be reached: directly, or only with help, and at which addresses | Measured by other peers |
| Whether it is there now | Measured by other peers |
| How much it was there over the last week and month, and how it usually sleeps | Measured by other peers |
| Round-trip time to the peers it talks to | Measured by other peers |
| Bandwidth, storage and computing it offers | The member's word, later checked against what it delivers |
| What it currently holds and does for the network | The network's own records |
| Country or region | The member's word, or worked out from its address |
| Its site minimum | The member's choice |

Roles are given out by fixed rules from these facts, so that every peer can work out who should do what and check another peer's claim to a role.

## Crawling

- A crawl request is the one way work comes in. It names the member who asked, follows links that match its pattern, and captures each page once per crawl. There are no timers ([decision 9](../decisions/009-requests.md)).
- There is no budget per member until someone abuses the network's capacity ([decision 7](../decisions/007-no-request-budget.md)).
- Two rate limits hold for every site: one per peer, and one for the whole network. Peers that share a network address each count as their own visitor, for now ([decision 10](../decisions/010-two-rate-limits.md)). Any case where the network could exceed a site's limit is named in the design.
- Only public pages are collected. Each network's owners decide whether to honour `robots.txt`. Bot blockers are never got past ([decision 2](../decisions/002-scope.md), [decision 53](../decisions/053-bot-blockers-are-not-got-past.md)).
- When capacity runs out, work stops and the network says which resource it lacks ([decision 12](../decisions/012-when-full-stop.md)).
- A peer slows down everywhere when its address is in trouble with many sites at once ([decision 40](../decisions/040-protecting-the-connection.md)).

## Keeping captures

- What the server sent is kept as it was sent, signed by the peer that fetched it ([decision 34](../decisions/034-signed-captures.md)). Older captures are never discarded to make room.
- A network aims for a number of copies of every capture, set by its owners and three to start. It allows fewer when too few peers are willing to hold a site.
- A capture counts as safe only once two peers hold it, where two are willing.
- A peer about to leave with the only copy of something warns its member first.
- Copies carry only text; each holder builds its own rows ([decision 11](../decisions/011-parsing-at-capture.md)).

## Queries

- Every member can query the whole corpus with read-only SQL ([decision 13](../decisions/013-sql-in-results-out.md)).
- Work happens where the data is, so a count over a million pages can return one number. Answers are exact.
- A query that cannot reach some part of its answer fails and names what it could not reach. It never returns part of an answer as if it were whole.
- Queries take seconds to minutes. Naming sites makes them cheaper.
- Peers that answer part of a query see that part and the member who asked. The network does not judge what members ask ([decision 19](../decisions/019-no-judgment-of-use.md)).

## Removal

- An admin removes content alone and at once. The removal stays as the record, and removed pages and hosts are not collected again ([decision 15](../decisions/015-policy-not-in-program.md), [decision 16](../decisions/016-removal-is-the-trace.md)).
- A peer that was away applies every removal before it serves anything.

## Trust

- Members are approved, but approval does not prove honesty. Nobody can forge another member's request, another peer's capture, or an admin's removal.
- Weaknesses are named and not built against until they are seen ([decision 18](../decisions/018-accepted-weaknesses.md)).

## How the work is done

- **Measurement first.** The network starts as peers that do nothing but find each other and measure each other: who is there, how they can be reached, and how available they have been. Peers come and go, the network grows and shrinks, routers and connections fail. Nothing else is built until those measurements are dependable.
- **Then roles, then work.** Rules turn the measurements into roles. Crawling, copies and queries come after.
- **Existing algorithms and libraries first.** A part of OWC's own needs a reason no existing one fits. To weigh first: SWIM with the Lifeguard improvements and the phi accrual failure detector for who is there; Scuttlebutt gossip for what peers say about themselves; the `foca` and `chitchat` crates; libp2p's AutoNAT v2, Circuit Relay v2, DCUtR and gossipsub for reaching peers; Raft's own member changes where a group must agree.
- **Simulated time.** The logic runs without a network, disk or clock of its own, so tests can run days of peers coming and going in seconds, repeatably from a seed (for example with `turmoil` or `madsim`). Real routers are tested in the [test world](../../testworld/README.md).
- **Every case is measured before it is built for.** A failure nobody has seen in the test world is named, not solved.

What was learned about the world while building the first network is in [facts](facts.md).
