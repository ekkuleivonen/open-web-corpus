---
topic: peers
summary: "What a peer is, whose it is, the two kinds of peer, and what each one holds."
decisions: [3, 6, 24, 25, 26, 34, 37]
---

# Peers

A peer is one running copy of OWC. It is a single program with these parts.

| Part | Job |
|---|---|
| Fetcher | Takes crawl work, requests pages within the rate limits, records every fetch, failed or not. |
| Store | Keeps sealed batches called segments: capture records, their raw text and their rows, for part of one site. |
| Parser | Turns HTML into rows as each page is captured. Fixed and versioned. |
| Tables | Rebuildable rows, in Parquet (a standard columnar file format). |
| Query engine | Runs SQL over local tables and asks other peers for the rest. Proposed: Apache DataFusion. |
| Network module | Finds peers, moves data and notes, takes and hands out work. Proposed: libp2p, an existing peer-to-peer library that also connects machines behind home routers. |
| Command line | SQL and every other action. |
| Local catalog | A small embedded database (SQLite) for settings, work in progress and notes. |

**Identity.** Every installation creates an Ed25519 key pair on first run. The public key is the peer's identity, its **peer key**. Captures and the peer's other work are signed with it, each under a label that says what is signed. *(Decided: see decision 34.)*

**A peer belongs to a member's group.** A member is a person, with a **member key** that signs what the person does: crawl requests, queries, flags and principles. A member runs one peer or many. Together they are a **group**, with a **group key** that signs each peer's membership pass. Both keys are made from one **member secret**, and nothing shows that they belong together. So a peer's key and its network address say nothing about what its member asks for or how they vote. *(Decided: see decision 37.)*

- **The first peer.** It creates the member secret, and with it the two keys. [Admin](admin.md) says how they are approved.
- **Another peer.** It is added from a machine that holds the member secret, with a one-time code. The new peer makes its own peer key, and the group key signs its pass. No admin is involved and no secret moves. *(Decided)*
- **What a peer needs.** Its peer key and its pass are enough to crawl, store and serve. Asking for a crawl, flagging and querying need the member key. Which of a member's machines hold the member secret is open: every copy is a backup, and every copy is the whole person if that machine is stolen. *(Open)*
- **One group is one person's.** Peers of a group are not treated as independent of each other. They do not hold every copy of a part or keep the same site's books together, and a peer whose work is checked is checked by a peer of another group. *(Proposed)*

**A peer belongs to one network.** To join another it leaves the one it is in, and that network's data stays behind in its own folder. *(Decided)*

**Two kinds of peer, and no more.** Laptops that sleep and machines that never do must both work. Each peer's share of time online is measured and published, and a peer is either reliable or not. There are no other tiers. A bookkeeper is not a third kind: every reliable peer keeps the books for some sites, as one of its chores. The chores that need staying power go to reliable peers: keeping sites' books, holding the shared state and counting votes, and holding the copies that must always be reachable. A peer that stops being reliable loses them automatically. Reliable is about being online, not about being called: a reliable peer that is not an open peer does its chores over its open lines (see [networking](networking.md)). A laptop crawls, computes and holds extra copies while it is awake. *(Decided: all kinds must work, two kinds only. Proposed: the rest.)*

**Who holds what.** Things are fetched when needed, not copied to everyone. Everything shared is signed, by an admin or by the member or the peer it belongs to, so it can be fetched from any peer and checked. *(Decided: fetch when needed. Proposed: the split.)*

| Who | Holds |
|---|---|
| Every peer | Its own peer key and membership pass, the admins' keys, the short list of removed keys, a few open peers to start from, and the parts of the corpus placed on it. |
| A machine the member works at | Also the member secret. |
| Reliable peers | Also the shared state: the network record, the member list, the list of reliable peers, everyone's principles, the flags, and a short summary of every site. And the books of the sites they keep (see [crawling](crawling.md)). |
| Fetched when needed, and cached | The rules, the settings, and anything else in the rows above that a peer does not hold. |

**No query without the minimum.** A peer answers queries only from members whose peers offer the network's minimum. Nothing checks, at first, that a peer delivers what it offers. *(Decided: the rule.)* Nobody can tie a member to their group, so how the rule is checked is open. The simplest reading is that every group must offer the minimum to keep its passes. *(Open)*

## Weaknesses accepted on purpose

Named, and not built against until they are seen. *(Decided)*

| Weakness | What we would do if it is misused |
|---|---|
| The reliable peers count the votes and keep the books. A peer that does not check their count is trusting it, and a bad bookkeeper can stall or misreport one site's crawl. | None. Everything they hold is signed, so anyone can check. |
| Whoever gets hold of a member secret is that member: their vote, and crawl requests and flags in their name. | None. The member asks the admins to remove the old key and approve a new one. |
