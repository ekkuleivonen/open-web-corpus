---
topic: peers
summary: "What a peer is, the two kinds of peer, and what each one holds."
decisions: [3, 6, 24, 25, 26, 34]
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

**Identity.** Every installation creates an Ed25519 key pair on first run. The public key is the peer's identity. Captures and notes are signed with it, each under a label that says what is signed. *(Decided: see decision 34.)*

**A peer belongs to one network.** To join another it leaves the one it is in, and that network's data stays behind in its own folder. *(Decided)*

**Two kinds of peer, and no more.** Laptops that sleep and machines that never do must both work. Each peer's share of time online is measured and published, and a peer is either reliable or not. There are no other tiers. A bookkeeper is not a third kind: every reliable peer keeps the books for some sites, as one of its chores. The chores that need staying power go to reliable peers: keeping sites' books, holding the shared state and counting votes, relaying, and holding the copies that must always be reachable. A peer that stops being reliable loses them automatically. A laptop crawls, computes and holds extra copies while it is awake. *(Decided: all kinds must work, two kinds only. Proposed: the rest.)*

**Who holds what.** Things are fetched when needed, not copied to everyone. Everything shared is signed, by an admin or by the peer it belongs to, so it can be fetched from any peer and checked. *(Decided: fetch when needed. Proposed: the split.)*

| Who | Holds |
|---|---|
| Every peer | Its own key and membership pass, the admins' keys, the short list of removed peers, a few reliable peers to start from, its own principles, and the parts of the corpus placed on it. |
| Reliable peers | Also the shared state: the network record, the member list, the list of reliable peers, everyone's principles, the flags, and a short summary of every site. And the books of the sites they keep (see [crawling](crawling.md)). |
| Fetched when needed, and cached | The rules, the settings, and anything else in the rows above that a peer does not hold. |

**No query without the minimum.** A peer answers queries only from members whose peers offer the network's minimum. Nothing checks, at first, that a peer delivers what it offers. *(Decided: the rule.)*

## Weaknesses accepted on purpose

Named, and not built against until they are seen. *(Decided)*

| Weakness | What we would do if it is misused |
|---|---|
| The reliable peers count the votes and keep the books. A peer that does not check their count is trusting it, and a bad bookkeeper can stall or misreport one site's crawl. | None. Everything they hold is signed, so anyone can check. |
