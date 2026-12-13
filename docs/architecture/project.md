---
topic: project
summary: "What OWC is built on: the design rules, the licence, and what is left out on purpose."
decisions: [1, 2, 18, 21, 22, 23, 28, 72, 78, 81, 82]
---

# Project

The [overview](../overview.md) explains the aims of OWC. These constraints apply across the design. *(Decided)*

## The network

What a network of many peers must do is on the [requirements page](../network/requirements.md). Start from that page and the [facts about connections and tests](../network/facts.md) ([decision 78](../decisions/078-the-network-starts-again.md)). [Start with the work](../decisions/081-sharing-work.md): crawl, keep a copy, limit the resources a peer contributes and answer a question. Check what [Iroh](../decisions/082-iroh-first.md) can do for each. Human membership and measurements are not prerequisites for cooperating on explicitly trusted computers.

## Design rules

- [Storage](storage.md) keeps the original text and capture records. Fixed parsers, not AI, produce rebuildable rows. The [SQL schema](../schema.md) can change independently of the storage layout.
- [Queries](queries.md) return only requested rows. Ask separately about coverage, provenance or removals. OWC neither judges the purpose of a query nor runs user code.
- [Crawls](crawling.md) start from a request, not a private page list or a timer. There is no per-member request budget. [Decision 18](../decisions/018-accepted-weaknesses.md) records which problems would warrant additional measures.
- Query results are not saved to the corpus. OWC promises neither identical reruns nor evidence bundles.

## Licence and language

The [MIT licence](../../LICENSE) allows use, modification and sale with the copyright and permission notices intact. The project [measures success](../decisions/021-success-is-adoption.md) by adoption across one network or many.

[Rust](../decisions/028-rust.md) lets us ship a single program and protects against common memory errors when parsing untrusted pages. The test server and test world use the Python standard library and share no implementation with the program they test. The [contributor guide](../../CONTRIBUTING.md) covers development and how decisions are made.
