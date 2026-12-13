---
id: 81
title: "Start with the work peers share"
status: decided
topics: [project, networking, peers, admin, storage, crawling, queries]
summary: "Distribute a crawl and a verifiable copy first. Design placement, measurements and shared policy when the work needs them. Keep the full product requirements."
---

# 81. Start with the work peers share

**Start with a result.** Ask another computer to crawl, keep a copy and read it after the fetching computer goes away. The two computers can belong to the same person. This needs explicit permission to do the work, available resources and a way to recognise each peer. It does not need member registration, a network-wide settings service or a month of availability data.

**Take one requirement at a time.** For [crawling](../architecture/crawling.md#sharing-a-crawl), [storage](../architecture/storage.md#keeping-copies), [resource limits](../architecture/peers.md#sharing-capacity) and [queries](../architecture/queries.md#one-answer-from-many-peers), start with what one peer can do. Describe the exchange, what must survive an absence and which decisions cannot safely be made twice. Check the [Iroh tools](../network/iroh.md) against that problem before building anything. Test the smallest unresolved choice. Let the common design follow from what works.

**Measure when it matters.** We first meant to establish membership and measure peers before assigning any work ([decision 78](078-the-network-starts-again.md)). Two peers online for half the day can be very different choices for long-running work. But a peer can accept a copy now without predicting its availability next week. Compare placement choices against real work before requiring a measurement system. Agree pass marks before implementing an estimator.

**Keep the promises.** This changes the order of work, not the [requirements](../network/requirements.md). There is no special small-network protocol. Use the same permission checks for one person’s computers and, later, for different members. Establish whose authority each peer has before relying on human identity. Test the [membership and removal rules](../architecture/admin.md) before opening the network to others. Do not narrow exact SQL, retention or crawl coverage to fit a convenient protocol.

Work on the single peer and its interfaces can continue independently.
