---
topic: peers
summary: "What a peer is, whose it is, the two kinds of peer, and what each one holds."
decisions: [3, 6, 24, 25, 26, 34, 37, 40]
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

**Identity.** Every installation creates an Ed25519 key pair on first run. The private half is its **peer key**, which never leaves the machine. The public half is its **peer id**, the peer's identity. Captures and the peer's other work are signed with the peer key, each under a label that says what is signed. *(Decided: see decision 34.)*

**A peer belongs to a member's group.** A member is a person, with one **member key** that they keep. Two public ids are made from it. The **member id** is what the person acts under: crawl requests, queries, flags and principles. The **group id** is what their peers carry: a member runs one peer or many, together they are a **group**, and each peer's membership pass names the group id. Nothing shows that a member id and a group id belong together. So a peer's id and its network address say nothing about what its member asks for or how they vote. *(Decided: see decision 37.)*

- **The first peer.** It creates the member key, and with it the two ids. [Admin](admin.md) says how they are approved.
- **Another peer.** It is added with a one-time code from a peer the member already runs. The new peer makes its own peer key, receives a copy of the member key protected by the code, and gets its pass. No admin is involved. *(Decided)*
- **Every peer holds the member key.** So a member can ask for a crawl, flag and query from any of their machines, and each one is a backup of the key. Keeping the machines safe is the member's own responsibility: whoever holds one of them is that member. *(Decided)*
- **One group is one person's.** Peers of a group are not treated as independent of each other. They do not hold every copy of a part or keep the same site's books together, and a peer whose work is checked is checked by a peer of another group. *(Proposed)*

**A peer belongs to one network.** To join another it leaves the one it is in, and that network's data stays behind in its own folder. *(Decided)*

**Two kinds of peer, and no more.** Laptops that sleep and machines that never do must both work. Each peer's share of time online is measured and published, and a peer is either reliable or not. There are no other tiers. A bookkeeper is not a third kind: every reliable peer keeps the books for some sites, as one of its chores. The chores that need staying power go to reliable peers: keeping sites' books, holding the shared state and counting votes, and holding the copies that must always be reachable. A peer that stops being reliable loses them automatically. Reliable is about being online, not about being called: a reliable peer that is not an open peer does its chores over its open lines (see [networking](networking.md)). A laptop crawls, computes and holds extra copies while it is awake. *(Decided: all kinds must work, two kinds only. Proposed: the rest.)*

**Who holds what.** Things are fetched when needed, not copied to everyone. Everything shared is signed, by an admin or by the member or the peer it belongs to, so it can be fetched from any peer and checked. *(Decided: fetch when needed. Proposed: the split.)*

| Who | Holds |
|---|---|
| Every peer | A copy of the member key, its own peer key and membership pass, the admins' ids, the short list of removed ids, a few open peers to start from, and the parts of the corpus placed on it. |
| Reliable peers | Also the shared state: the network record, the member list, the list of reliable peers, everyone's principles, the flags, and a short summary of every site. And the books of the sites they keep (see [crawling](crawling.md)). |
| Fetched when needed, and cached | The rules, the settings, and anything else in the rows above that a peer does not hold. |

**What a member states.** Hardware and bandwidth, and nothing else: storage, cores, memory, how much bandwidth a peer may use, and whether it has a browser it can use. The program works out the rest, such as how many sites the peer fetches at once. Time online is measured, not asked. *(Decided: see decision 40.)*

**No query without the minimum.** A peer answers queries only from members whose peers offer the network's minimum. Nothing checks, at first, that a peer delivers what it offers. *(Decided: the rule.)* Nobody can tie a member to their group, so how the rule is checked is open. The simplest reading is that every group must offer the minimum to keep its passes. *(Open)*

## Weaknesses accepted on purpose

Named, and not built against until they are seen. *(Decided)*

| Weakness | What we would do if it is misused |
|---|---|
| The reliable peers count the votes and keep the books. A peer that does not check their count is trusting it, and a bad bookkeeper can stall or misreport one site's crawl. | None. Everything they hold is signed, so anyone can check. |
| Whoever gets hold of one of a member's machines has the member key, and is that member: their vote, and crawl requests and flags in their name. That includes a company the member rents a server from. | None. The member asks the admins to remove the old id and approve a new one. |
