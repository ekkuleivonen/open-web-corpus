---
topic: project
summary: "What OWC is built on: the design rules, the licence, and what is left out on purpose."
decisions: [1, 2, 18, 21, 22, 23, 28, 61, 72]
---

# Project

The [overview](../overview.md) explains the aims of OWC. These constraints apply across the design. *(Decided)*

## Software and network policy

- Each network starts with [one peer](../decisions/072-a-network-grows-from-one-peer.md). It holds every role until other peers join. The same rules govern networks of every size.
- [Owners](admin.md) set the network’s rules, including whether to honour `robots.txt`. All networks limit request rates. [Public access](../decisions/002-scope.md) defines scope, not permission to crawl.
- Members share all captures and contribute to every kind of work, including fetching. They set resource offers and a [site minimum](crawling.md#which-sites-a-peer-works-on), not a list of allowed sites. [Running a peer](../running-a-peer.md) covers connection exposure and other obligations.
- [Admins decide removals](removal.md). There is no project-wide prohibition list or member vote. A site owner’s request does not automatically stop crawling.

## Design rules

- [Storage](storage.md) keeps the original text and capture records. Fixed parsers, not AI, produce rebuildable rows. The [SQL schema](../schema.md) can change independently of the storage layout.
- [Queries](queries.md) return only requested rows. Ask separately about coverage, provenance or removals. OWC neither judges the purpose of a query nor runs user code on remote peers.
- There is no global action log. Ordering matters within each shelf’s catalogue, the network record and the sequence of peer rankings. Other signed records can be checked independently. No tokens or blockchain are required.
- [Crawls](crawling.md) start from a request, not a private page list or a timer. There is no per-member request budget. [Decision 18](../decisions/018-accepted-weaknesses.md) records which problems would warrant additional measures.
- Query results are not saved to the corpus. The network promises neither identical reruns nor evidence bundles. New members check `owc status` rather than waiting for email.

## Licence and language

The [MIT licence](../../LICENSE) allows use, modification and sale with the copyright and permission notices intact. The project [measures success](../decisions/021-success-is-adoption.md) by adoption across one network or many.

[Rust](../decisions/028-rust.md) lets us ship a single program and protects against common memory errors when parsing untrusted pages. The test server and test world use the Python standard library and share no implementation with the program they test. The [contributor guide](../../CONTRIBUTING.md) covers development and how decisions are made.
