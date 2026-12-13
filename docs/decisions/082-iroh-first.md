---
id: 82
title: "Start with Iroh, build the corpus rules"
status: decided
topics: [networking, peers, project]
summary: "Start with Iroh for communication and check its tools for each shared operation. Build and test the missing corpus behaviour."
---

# 82. Start with Iroh, build the corpus rules

A member should be able to run a peer at home without changing router settings or depending on a particular company. One developer should be able to follow a request from the command line to the peer that answers it.

**Start with Iroh.** It already connects peers by public key, tries direct paths, uses relays when necessary and dispatches incoming connections by protocol. Start with one endpoint per peer and its existing Ed25519 identity ([decision 34](034-signed-captures.md)). Do not build another transport, login handshake, relay protocol or general routing layer. Keep the private control socket separate.

**Keep the network independent.** Prefer member-run help using upstream software. Outside services are optional for trials within their terms. Demonstrate joining and recovering without them, including without outside address lookup. No particular peer, relay or directory is indispensable. This does not mean that two isolated computers can always make contact.

**Build the missing behaviour.** Iroh authenticates the endpoint. OWC decides which member it represents, what they may do, what evidence survives disconnection and which data makes an answer complete. A connection cannot replace a signature that someone else must check years later.

[Decision 78](078-the-network-starts-again.md) still sets the starting point and [decision 81](081-sharing-work.md) the order of work. For each need, check the [upstream support](../network/iroh.md) first. Consider the companion tools for direct requests, synchronisation, notifications and bulk transfer on their own merits. A library need not solve human governance to help share a crawl. Prefer a working upstream mechanism over a bespoke one. Neither the number of dependencies nor the number of protocols is the goal. Test our use of the library and the outcome for members, not the library’s own matrix of routers and paths.

This settles the starting point, not a package list, dependency version, message format, agreement rule or measurement threshold. [Networking](../architecture/networking.md) describes the proposed first integration. [Membership](../architecture/admin.md) covers sharing between people. The network is not implemented.
