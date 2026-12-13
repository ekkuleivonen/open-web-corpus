---
id: 81
title: "Design from the feature people use"
status: decided
topics: [project, networking, peers, admin, storage, crawling, queries]
summary: "Start with the feature on one peer. Identify what sharing work or storage improves. Then use Iroh for the exchanges that improvement needs."
---

# 81. Design from the feature people use

**1. What do we want people to be able to do?** Start at the [command line](../architecture/cli.md), [desktop app](../architecture/gui.md) or [tables](../schema.md). Follow a real request, result and failure through one peer. For a missing feature, describe what a person should see first. One peer is a useful product. Its interface shows what the work means, not how several peers must divide it.

**2. How would sharing the work or storage help?** Identify the constraint on one computer. Decide what another peer could do, keep or reuse. Compare the [benefit and cost](../architecture/README.md#what-should-improve-with-more-peers) on the same workload. Keep the [guarantees](../network/requirements.md). A faster crawl that sends too many requests or a faster count that omits a site is a failure. If one peer already does the work well, it can stay there.

**3. What has to travel over Iroh?** Name the peers, the information each needs and what must still be true if a reply is lost. Use [Iroh for transport](082-iroh-transport.md). Check its existing tools against those exchanges. Build only the missing behaviour. Let common mechanisms emerge from working features. Do not narrow SQL, retention or crawl coverage to fit the first experiment.

## First demonstration

Ask a home computer to crawl from a laptop. Close the laptop, reconnect and keep a verifiable copy. Query it with the home computer switched off. This improves on [controlling a single remote peer](../architecture/gui.md#remote-control): the laptop can now use the evidence without that peer. It does not demonstrate distributed SQL.

[Decision 78](078-the-network-starts-again.md) originally put peer measurements before useful work. That order was wrong. A peer can accept a copy now without predicting its availability next week. Test whether availability evidence improves placement when we have copies to place. Agree pass marks before building an estimator.

Start on computers explicitly trusted by one person. Check the peer, permission and local resources from the first operation. Establish [human authority](../architecture/admin.md) where the work needs it and test membership and removal before inviting others. Neither a registration service nor a survey of all peers comes first. Use the [same rules as the network grows](072-a-network-grows-from-one-peer.md).
