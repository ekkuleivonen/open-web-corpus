---
topic: project
summary: "What OWC is built on: the design rules, the licence, and what is left out on purpose."
decisions: [1, 2, 18, 21, 22, 23, 28, 61, 72]
---

# Project

The rules the whole design follows, and what is deliberately not part of it.

## Design rules

1. **Raw text is the record. Tables can be rebuilt.** We keep what the server sent. Tables are computed from it by fixed parsers, so they can be thrown away and rebuilt. No AI is involved. *(Decided)*
2. **One program, and every peer is in a network.** A network can have one peer. That is how a network starts, not a product of its own. That one peer holds every role and all the data, and as peers join, the same rules spread the roles, the work and the data by themselves. Where there are fewer peers than a rule asks for, a network has what there is, and no rule exists only for a small network. What grows with a network, such as the parts of a site and the shelves, starts as one, and a measurement adds the next. *(Decided: see decision 72.)*
3. **In or out.** A network has one set of rules and capabilities, written by its owners. A member does every kind of work the network does, or does not join. There are no per-peer options about what kind of work to do, and no opting out of fetching. The one choice a member has is which sites their peers work on (see [crawling](crawling.md)). This is what keeps the rules simple. *(Decided)*
4. **Everything is shared and distributed by default.** Data, crawling and query computation are spread across the members without anyone asking. Each peer announces how much it offers, and a minimum is required. *(Decided)*
5. **SQL in, results out.** A query returns the rows it asked for and nothing else. Coverage, verification, removals and membership are all tables, there for anyone who asks. Nothing is attached to a result that the member did not ask for. *(Decided)*
6. **The program carries mechanisms. Each network carries its own policy.** Nothing about law or morals is built in. What leaves a corpus is decided by the network's admins. The only limits the program enforces by itself are technical. *(Decided)*
7. **Build the simplest thing each stage needs.** A mechanism that guards against a misuse nobody has seen yet is named, and not built. *(Decided)*
8. **The tables you query are not how data is stored.** The tables in the [schema](../schema.md) are what members see and write SQL against. Underneath, storage is arranged for crawling, copying and answering: parts, segments, text, rows rebuilt by each holder, and `hosts` worked out from the segments when asked. Either side can change without the other. *(Decided)*

## Licence and language

**Licence:** MIT. Anyone may use, change and sell OWC, and copies must keep the copyright notice. *(Decided)*

Implementation language: Rust, because the main candidate components are Rust libraries and it produces a single program. The code is one Cargo workspace, with one crate per part in `crates/`. *(Decided)*

Test tooling does not have to match. The test server and the test world are written in Python with the standard library only, because Python is quicker to change and they share no code with the program they test. *(Decided)*

## Left out on purpose

| Not included | Why |
|---|---|
| Per-peer choices about what kind of work to do | In or out (rule 3). |
| A list of sites that may be crawled | Any member can ask for any site. Each peer says which sites it works on. |
| Members flagging or voting on content | Only admins remove content (see [removal](removal.md)). |
| Hiding a member's network address from other members | Peers connect directly and show their member id (see [networking](networking.md)). |
| Coverage or verification attached to results | Ask for them in SQL (rule 5). |
| Saved results, identical reruns and evidence bundles | SQL in, results out. Nothing is stored back into the network. |
| Private lists of pages, and automatic re-crawling on a timer | One way in: a crawl request, scheduled at once. A new crawl takes a new crawl request. |
| Budgets for crawl requests | Everyone gets what the network can carry, until someone abuses it (see [crawling](crawling.md)). |
| Email | Newcomers check `owc status`. Admins work through `owc member`. |
| Private data | Everything belongs to the network. |
| Legal or moral rules, and lists of forbidden content | Each network's policy, and its admins' decisions. |
| AI in the tables | Fixed code only. |
| Images and other media | Text only. |
| Logging in or paying to reach a page | Outside the public web. |
| Tokens or a blockchain | Not needed. |
| One log of every action, shared by all peers | Order matters in three places only, and each has a small log of its own: a shelf's catalogue, kept by its librarians, the network record, and the ranking of peers, where each ranking is worked out from the one before it and the shift's notes. Everything else is a signed note that can be checked wherever it came from. |
| User-defined code on other peers | A safety boundary. |
| Inspecting or judging queries | The network has no opinion on what people ask. |
