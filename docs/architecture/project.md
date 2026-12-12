---
topic: project
summary: "What OWC is built on: the design rules, the licence, and what is left out on purpose."
decisions: [1, 2, 18, 21, 22, 23, 28, 61, 72]
---

# Project

OWC is software for networks that share public web text and answer questions about it. People and agents can query what a network already holds instead of collecting it for each question. These rules describe the design; the [README](../../README.md) explains what people can use today.

## Software and network policy

The software collects text from pages people can read without logging in or paying. That scope does not grant permission to crawl a particular site. Each network’s owners choose whether to honour `robots.txt`, along with the network’s rules, capabilities and limits. Rate limits apply in every network. A site owner’s request does not itself stop crawling; [removal](removal.md) explains how to raise it with that network’s admins. *(Decided: see [decision 2](../decisions/002-scope.md).)*

Members should read those choices before joining: every peer fetches, and its connection can be blocked or challenged by sites. Members can set which sites their own peers fetch and keep, but cannot opt out of a kind of work. [Admin](admin.md) explains membership, key exposure and the authority members entrust to admins and owners. Anyone can start a network; success means adoption, in one network or many. *(Decided)*

## Design rules

1. **Raw text is the record. Tables can be rebuilt.** We keep what the server sent. Tables are computed from it by fixed parsers, so they can be thrown away and rebuilt. No AI is involved. *(Decided)*
2. **One program, and every peer is in a network.** A network can have one peer. That is how a network starts, not a product of its own. That one peer holds every role and all the data, and as peers join, the same rules spread the roles, the work and the data by themselves. Where there are fewer peers than a rule asks for, a network has what there is, and no rule exists only for a small network. What grows with a network, such as the parts of a site and the shelves, starts as one, and a measurement adds the next. *(Decided: see decision 72.)*
3. **Members accept the network’s configuration.** A network has one set of rules and capabilities, written by its owners. A member does every kind of work the network does, or does not join. There are no per-peer options about what kind of work to do, and no opting out of fetching. The one choice a member has is which sites their peers work on (see [crawling](crawling.md)). This is what keeps the rules simple. *(Decided)*
4. **Everything is shared and distributed by default.** Data, crawling and query computation are spread across the members without anyone asking. Each peer announces how much it offers, and a minimum is required. *(Decided)*
5. **SQL in, results out.** A query returns the rows it asked for and nothing else. Coverage, verification, removals and membership are all tables, there for anyone who asks. Nothing is attached to a result that the member did not ask for. *(Decided)*
6. **Network admins decide removals.** The software has no legal or moral rules or built-in list of forbidden content. Admins apply their network’s policy through the removal mechanism. The program enforces technical limits. *(Decided)*
7. **Build the simplest thing each stage needs.** A mechanism that guards against a misuse nobody has seen yet is named, and not built. *(Decided)*
8. **The tables you query are not how data is stored.** The tables in the [schema](../schema.md) are what members see and write SQL against. Underneath, storage is arranged for crawling, copying and answering: parts, segments, text, rows rebuilt by each holder, and `hosts` worked out from the segments when asked. Either side can change without the other. *(Decided)*

## Licence and language

**Licence:** MIT. Anyone may use, change and sell OWC under the [licence](../../LICENSE), keeping its copyright and permission notices. *(Decided)*

Implementation language: Rust, because the main components are Rust libraries, it produces a single program, and memory safety matters when reading hostile web responses. The code is one Cargo workspace, with one crate per part in `crates/`. *(Decided)*

Test tooling does not have to match. The test server and the test world are written in Python with the standard library only, because Python is quicker to change and they share no code with the program they test. *(Decided)*

The maintainer has the strongest voice in the project today; that is intended to fade as contributors join. *(Decided: see [decision 22](../decisions/022-the-project.md).)*

## Scope boundaries

| Not included | Why |
|---|---|
| Per-peer choices about what kind of work to do | In or out (rule 3). |
| A built-in list of sites that may be crawled | Any member can ask for any site. Each peer says which sites it works on. |
| Members flagging or voting on content | Only admins remove content (see [removal](removal.md)). |
| Hiding a member's network address from other members | Peers connect directly and show their member id (see [networking](networking.md)). |
| Coverage or verification attached to results | Ask for them in SQL (rule 5). |
| Saved results, identical reruns and evidence bundles | SQL in, results out. Nothing is stored back into the network. |
| Private lists of pages, and automatic re-crawling on a timer | One way in: a crawl request, scheduled at once. A new crawl takes a new crawl request. |
| Budgets for crawl requests | Everyone gets what the network can carry, until someone abuses it (see [crawling](crawling.md)). |
| Email notifications | Newcomers check `owc status`. Admins work through `owc member`. |
| Private captures | Captured data is shared with every member of the network. |
| Legal or moral rules, and lists of forbidden content | Each network's policy, and its admins' decisions. |
| AI in the tables | Fixed code only. |
| Images and other media | Text only. |
| Logging in or paying to reach a page | Outside the public web. |
| Tokens or a blockchain | Not needed. |
| One log of every action, shared by all peers | Order matters in three places only, and each has a small log of its own: a shelf's catalogue, kept by its librarians, the network record, and the ranking of peers, where each ranking is worked out from the one before it and the shift's notes. Everything else is a signed note that can be checked wherever it came from. |
| User-defined code on other peers | A safety boundary. |
| Inspecting or judging queries | The network has no opinion on what people ask. |
