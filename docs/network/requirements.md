# What the network must do

A person can already [crawl, keep the evidence and ask questions](../getting-started.md) on one computer. The aim is to let people investigate more of the public web than they could collect, keep or process alone. A question about cancellation policies should be able to use terms already collected to study AI training, even years later.

These are requirements for the **planned** product. The first paragraph under each feature describes the improvement we want. The rules below it still apply when sharing is slower or a peer goes away. [How to compare designs](../architecture/README.md#what-should-improve-with-more-peers) is separate from these guarantees. Start on computers explicitly trusted by one person. Apply the [rules between people](#who-takes-part) before relying on human identity.

## Crawling

A person can close their laptop after another peer accepts the crawl. When one peer limits progress, sharing the work should collect more distinct pages in the same time, both across many sites and within a large site. Measure how far apart the earliest and latest fetches are. Fetching public pages from different places may also improve coverage. Asking for [regional comparisons](../architecture/crawling.md#where-a-page-was-fetched) is still open.

- A crawl request is the one way work comes in. It names the member who asked, follows links that match its pattern, and captures each page once per crawl. There are no timers ([decision 9](../decisions/009-requests.md)).
- There is no budget per member until someone abuses the network's capacity ([decision 7](../decisions/007-no-request-budget.md)).
- Two rate limits hold for every site: one per peer, and one for the whole network. Neither rises with the number of peers. Peers that share a network address each count as their own visitor, for now ([decision 10](../decisions/010-two-rate-limits.md)). Any case where the network could exceed a site's limit is named in the design.
- Only public pages are collected. Each network's owners decide whether to honour `robots.txt`. Bot blockers are never got past ([decision 2](../decisions/002-scope.md), [decision 53](../decisions/053-bot-blockers-are-not-got-past.md)).
- When capacity runs out, work stops and the network says which resource it lacks ([decision 12](../decisions/012-when-full-stop.md)).
- A peer slows down everywhere when its address is in trouble with many sites at once ([decision 40](../decisions/040-protecting-the-connection.md)).

## Keeping captures

Keep a collection too large for one computer and let people use it when the original fetcher is gone. Count distinct history, not the space occupied by copies. Judge protection against loss separately from the ability to read the evidence now. Repair from a surviving copy: a new fetch cannot recreate an earlier moment.

- What the server sent is kept as it was sent, signed by the peer that fetched it ([decision 34](../decisions/034-signed-captures.md)). Older captures are never discarded to make room.
- The same target number of copies applies to each capture. The network’s owners set it. The default is three. A network keeps fewer when too few peers are willing to hold a site.
- The network reports how many copies it has and where it falls short. It works towards the target for existing as well as new captures when owners change it, copies are lost or capacity returns.
- Peers can account for every capture exactly once, however many copies exist, and tell where it can be read or that no copy is reachable. A capture can be safe but unreadable while all its holders sleep.
- A capture counts as safe only once two peers hold it, where two are willing.
- A peer about to leave with the only copy of something warns its member first.
- Copies carry the signed record and any kept text, never derived rows. Each holder builds its own rows ([decision 11](../decisions/011-parsing-at-capture.md)).

## Queries

Let someone ask a new question of existing evidence without another crawl or a download of the whole collection. Distribute computation so that some questions too large for one peer can finish. Measure how much data moves, which questions fit, and how many people can work at once. A smaller answer alone proves none of these.

- Every member with at least one peer offering the network minimum can query the whole corpus with read-only SQL ([decision 13](../decisions/013-sql-in-results-out.md)).
- Work happens where the data is, so a count over a million pages can return one number. Answers are exact for one corpus snapshot. No copy or retry adds a row, and no missing input counts as an empty result.
- A query that cannot reach some part of its answer fails and names what it could not reach. It never returns part of an answer as if it were whole.
- Queries take seconds to minutes. Naming sites makes them cheaper.
- Peers that answer part of a query see that part and the member who asked. The network does not judge what members ask ([decision 19](../decisions/019-no-judgment-of-use.md)).

## Resource limits

Make a modest contribution useful. Someone with limited upload capacity can still help with a calculation over local documents. A faster computer can take more work without becoming indispensable.

- A person can set how much disk, bandwidth and computing each of their peers contributes. Say what is counted. Local and remote work compete for the same resources. Another peer cannot raise those limits.
- A peer may decline work it cannot afford. Distinguish a refusal from a lost reply. When no suitable peer can continue, report what is known to be missing. Never declare a copy safe, a crawl finished or a query complete because a peer ran out of resources.
- Local limits do not increase a site’s allowance, lower the target number of copies or change what a query means. The [minimum contribution for query access](../decisions/006-shared-by-default.md) is separate from these limits. Set its value from [real workloads](../decisions/005-configuration.md).

## The shape of the network

- **No central server.** Every role is held by members' peers. The network keeps working when any one peer, including the first, is gone. Neither a particular relay nor an outside address lookup service may be required. Where a path needs help, members must be able to provide it.
- **Peers are ordinary computers.** Servers, home computers behind home routers, and laptops that sleep and move all take part without manual home router changes. Work that needs a peer to stay online goes to peers with the best record of staying online.
- **One peer is a whole network.** As peers join, roles, data and work spread among them by themselves. Where there are fewer peers than a rule asks for, the network has what there is. No rule exists only for small networks ([decision 3](../decisions/003-one-product-the-network.md), [decision 72](../decisions/072-a-network-grows-from-one-peer.md)).
- **Peers come and go.** They join, leave, sleep, change address, and get cut off and come back, at any time and in any number. The network grows and shrinks without anyone stepping in.
- **The network can see itself.** Every peer can tell who is in the network, how each peer can be reached, and how much each peer has been available, without trusting any one peer's word for it.

## Who takes part

These are the standing rules for sharing between people. [Which decisions need shared authority](../architecture/admin.md#what-needs-shared-authority) is under review. A lab exchange between known peers proves neither a person’s identity nor permission to work for strangers.

- Anyone can start a network, and becomes its first owner ([decision 52](../decisions/052-an-admin-approves-every-member.md)).
- An admin approves every member. Admins approve and remove members, remove content and make other admins. Only an owner changes a network's settings, takes the admin role away or makes another owner. An owner can step down only while another owner remains ([decision 17](../decisions/017-admins-and-owners.md)).
- Admins are trusted with as little as possible. Nothing the network needs to keep running depends on an admin or an owner doing a chore.
- Peers must be able to check who may act, which shared rules apply and what has been removed, even after the first peer disappears. A [network record](../glossary.md#network-record) is one proposal.
- A member has one identity of their own, separate from their peers, and can run several peers. Every peer belongs to one member and one network. Whatever a member does can be traced to that member, and nobody can act in another member's name.
- A member's peers do every kind of work the network asks of them. The one choice a member has is which sites their peers work on, through a site minimum ([decision 4](../decisions/004-in-or-out.md), [decision 41](../decisions/041-site-minimums.md)).
- Work is shared by default: nobody asks for it, and nobody queries without offering the network's minimum ([decision 6](../decisions/006-shared-by-default.md)).
- A member who disagrees with a network's rules can leave, or start another network.
- Before joining, a member is told what other members and service operators will see of them and their peer. An invitation lets someone ask to join; it does not admit them.

## Removal

- An admin removes content alone and at once. The removal stays as the record, and removed pages and hosts are not collected again ([decision 15](../decisions/015-policy-not-in-program.md), [decision 16](../decisions/016-removal-is-the-trace.md)).
- A peer that was away applies every removal before it serves anything.

## Trust

- Members are approved, but approval does not prove honesty. Nobody can forge another member's request, another peer's capture, or an admin's removal.
- Weaknesses are named and not built against until they are seen ([decision 18](../decisions/018-accepted-weaknesses.md)).

## What the network knows about each peer

Each peer has a [peer factsheet](../glossary.md#peer-factsheet). Other peers in the network can consult it even when that peer is away. It says who can vouch for each fact. This does not require sending every observation to every peer. A design may add facts, but needs a reason for each.

| Fact | Vouched for by |
|---|---|
| Peer id, and the member it belongs to | Signature |
| Software version and platform | The peer's own word |
| How it can be reached: directly or only with help, at which network addresses, from where and when tested | Measured by other peers |
| Whether it is there now | Measured by other peers |
| How much it was there over the last week and month, and how it usually sleeps | Measured by other peers |
| Round-trip time to the peers it talks to | Measured by other peers |
| Bandwidth, storage and computing it offers | The member's word, later checked against what it delivers |
| What it currently holds and does for the network | The network's own records |
| Country or region | The member's word, or worked out from its address |
| Its site minimum | The member's choice |

A reliability score alone is not enough. Two peers can be available half the time, one every night and the other for a few minutes at a time. Keep enough evidence to tell them apart by time of day in UTC and length of uninterrupted availability. Show how much was observed and how recently. A gap in the observations is not evidence that a peer was offline.

As each kind of work begins, peers need rules they can check for who may do what. Use this evidence to check claims about work and to choose peers when availability matters. [Test](../architecture/networking.md#what-to-test) an estimate against known histories and agreed bounds before relying on it. A peer can accept work now without predicting its future availability.

## How the work is done

[Start with the feature](../decisions/081-sharing-work.md), identify the benefit of distributing work or storage, then use [Iroh](iroh.md) for the required exchanges. Keep the [facts about connections and tests](facts.md) in mind. [Decision 78](../decisions/078-the-network-starts-again.md) sets the clean start. The [milestones](https://github.com/ekkuleivonen/open-web-corpus/milestones) say what to demonstrate. One peer and its interfaces can improve independently.
