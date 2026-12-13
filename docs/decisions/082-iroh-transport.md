---
id: 82
title: "Use Iroh for transport between peers"
status: decided
topics: [networking, peers, project]
summary: "Once a feature needs an exchange, use Iroh to connect the peers and check its companion tools before building our own. OWC owns the meaning of the work."
---

# 82. Use Iroh for transport between peers

[Decision 81](081-sharing-work.md) determines which work to share and why. A person should be able to contribute from home without changing router settings or depending on a particular company. One developer should be able to follow a request from the command line to the peer that answers it.

**Use Iroh.** It connects peers by public key, tries direct paths, uses relays when necessary and dispatches incoming connections by protocol. Start with one endpoint per peer and its existing Ed25519 identity ([decision 34](034-signed-captures.md)). Do not build another transport, login handshake, relay protocol or general routing layer. Keep the private control socket separate.

**Choose tools per exchange.** A request to start a crawl, news of its progress and the return of a large document have different delivery needs. Check [upstream support](../network/iroh.md) for direct requests, synchronisation, notifications and bulk transfer. Prefer a working upstream mechanism over a bespoke one. A tool need not solve human governance to help transfer a copy.

**Keep the network independent.** Prefer member-run help using upstream software. Outside services are optional for trials within their terms. Demonstrate joining and recovering without them, including without outside address lookup. No particular peer, relay or directory is indispensable. Two isolated computers cannot always make contact.

**Keep the decisions about work in OWC.** Iroh authenticates the endpoint. OWC chooses who to ask, checks permission and capacity, preserves evidence across absences and accounts for every input to an answer. An authenticated connection cannot replace a signature someone else must check years later.

Test [our integration](../architecture/networking.md#what-to-test) and the outcome for the person doing the work, not Iroh’s own matrix of routers and paths. This settles the transport, not a package list, dependency version, message format, agreement rule or measurement threshold. The network is planned.
