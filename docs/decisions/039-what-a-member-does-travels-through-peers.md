---
id: 39
title: "What a member does travels through other peers"
status: decided
topics: [networking, peers]
summary: "Whatever a member does under their member id is sealed in layers and passed through two peers of different groups. Every peer passes these on."
---

# 39. What a member does travels through other peers

Whatever a member does under their member id never goes straight from their peer to where it is going: a crawl request, a flag, a change of principles, a query. If it did, the peer receiving it would see the member id and a network address together, and decision 37 would protect nothing. A peer's membership pass is a different thing: it names the group id and never the member id, so a peer shows it directly.

It is sealed in layers and passed through two other peers first. The first sees the network address it came from and not where it is going. The second sees where it is going and not where it came from. Neither can read it. The two come from different groups, and from a different group than the destination.

Every peer passes these on for others. It is one more chore that nobody declines (decision 4), and a peer that is not open does it over its open lines (decision 38). Because every peer does it, a peer that hands one over may have written it or may be passing it on.

Where nothing is urgent, as with a crawl request, a flag or a change of principles, the sending peer waits a short random time first, so that the moment something appears in a public table says less about where it came from.

A query's answer comes back the same way.

Not settled: what that costs, and what a network does while it has too few groups for such a path.
