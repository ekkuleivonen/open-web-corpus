---
topic: peers
summary: "What a peer is, whose it is, the two kinds of peer, and what each one holds."
decisions: [3, 6, 24, 25, 26, 34, 37, 40, 41, 43, 46, 51]
---

# Peers

A peer is one running copy of OWC. It is a single program with these parts.

| Part | Job |
|---|---|
| Fetcher | Takes crawl work, requests pages within the rate limits, records every fetch, failed or not. |
| Store | Keeps sealed batches called segments: capture records and their raw text, for part of one site, each with a rows folder beside it that holds what the parsers made of it. |
| Parsers | Turn each kept document into rows: HTML, XML, JSON, CSV and TSV. Fixed, with one version for all of them. |
| Tables | Rebuildable rows, in Parquet (a standard columnar file format). |
| Query engine | Runs SQL over local tables and asks other peers for the rest. Proposed: Apache DataFusion. |
| Network module | Finds peers, moves data and notes, takes and hands out work. Proposed: libp2p, an existing peer-to-peer library that also connects machines behind home routers. |
| Command line | SQL and every other action. |
| Local catalog | A small embedded database (SQLite) for settings, work in progress and notes. |

**Identity.** Every peer creates an Ed25519 key pair on first run. The private half is its **peer key**, which never leaves the machine. The public half is its **peer id**, the peer's identity. Captures and the peer's other work are signed with the peer key, each under a label that says what is signed. *(Decided: see decision 34.)*

**A peer belongs to a member.** A member is a person, with one **member key** that they keep. One public id is made from it, the **member id**. A member runs one peer or many, and each peer's membership pass names the member id. So anyone can see which peers are whose, and a peer that connects to another sees its member id beside its network address. *(Decided: see decision 37.)*

- **The first peer.** It creates the member key, and with it the member id. [Admin](admin.md) says how it is approved.
- **Another peer.** It is added with a one-time code from a peer the member already runs. The new peer makes its own peer key, receives a copy of the member key protected by the code, and gets its pass. No admin is involved. *(Decided)*
- **Every peer holds the member key.** So a member can ask for a crawl and query from any of their machines, and each one is a backup of the key. Keeping the machines safe is the member's own responsibility: whoever holds one of them is that member. *(Decided)*
- **One member's peers are one person's.** They are not treated as independent of each other. They do not hold every copy of a part or keep the same site's books together, and a peer whose work is checked is checked by another member's peer. Where only one member's peers are willing to hold a site, they hold every copy of it (see [storage](storage.md)). *(Proposed)*

**A peer belongs to one network.** A machine can run separate peers for different networks at the same time, each in its own folder under `<data>/networks/<name>/` with its own peer key, member key and process. Leaving a network keeps that network's data behind in its own folder. *(Decided: see decisions 3, 37 and 51.)*

**Two kinds of peer, and no more.** Laptops that sleep and machines that never do must both work. Each peer's time online is measured and published, and a peer is either reliable or not. There are no other tiers. A bookkeeper is not a third kind: every reliable peer keeps the books for some sites, as one of its chores. The chores that need staying power go to reliable peers: keeping sites' books, holding the shared state, and holding the copies that must always be reachable. A peer that stops being reliable loses them automatically. Reliable is about being online, not about being called: a reliable peer that is not an open peer does its chores over its open lines (see [networking](networking.md)). A laptop crawls, computes and holds extra copies while it is awake. *(Decided: all kinds must work, two kinds only. Proposed: the rest.)*

**Which peers are reliable.** The top of a ranking, not the peers that pass a fixed bar. A bar such as "online 95% of the time" fails where a whole network is unreliable: nobody passes it, and the network has no bookkeepers. *(Decided: see decision 43.)*

- **The score.** For each peer, the share of time it was online over the last 30 days, and the same over the last 7 days. The score is the average of the two. A new peer starts at the bottom and climbs, and a peer that was good for weeks and poor last week drops quickly.
- **The line.** A peer that answered no check since the last list is not ranked, so a dead peer does not keep a place. Of the peers that are ranked, the top third are the reliable peers, and never fewer than three where there are three.
- **Who measures.** A few reliable peers ask each peer whether it is there, at random moments, and sign what they saw. A peer never reports its own time online, and anyone can add up the same reports.
- **The list.** The reliable peers are named in a numbered, signed **list of reliable peers**, published every 6 hours. It carries the bandwidth each of them offers, which decides how many sites' books a peer keeps (see [crawling](crawling.md)). Every message about a site's books names the number of the list it was worked out from, and a peer with an older list fetches the newer one before it acts. So two peers never work from different lists without noticing.
- **Who publishes it.** An admin's peer, by itself, with no person involved. If every admin's peer is off, the last list keeps working and does not change. *(Proposed)*
- The two periods, the share and how often the list is published are settings in the network record. `owc stats` shows where the line falls, so a network's admins can see when its reliable peers are weak.

**Who holds what.** Things are fetched when needed, not copied to everyone. Everything shared is signed, by an admin or by the member or the peer it belongs to, so it can be fetched from any peer and checked. *(Decided: fetch when needed. Proposed: the split.)*

| Who | Holds |
|---|---|
| Every peer | A copy of the member key, its own peer key and membership pass, the admins' ids, the removed list, a few open peers to start from, and the parts of the corpus placed on it. |
| Reliable peers | Also the shared state: the network record, the member list, the list of reliable peers, what each peer announced, and the removals. And the books of the sites they keep (see [crawling](crawling.md)). |
| Fetched when needed, and cached | The rules, the settings, and anything else in the rows above that a peer does not hold. |

**What a member states.** Hardware and bandwidth: storage, cores, memory, how much bandwidth a peer may use, and whether it has a browser it can use. And which sites the peer works on, as two site minimums (see [crawling](crawling.md)). The program works out the rest, such as how many sites the peer fetches at once. Time online is measured, not asked. A member can change any of it at any time, and the peer announces the change. *(Decided: see decisions 40 and 41.)*

**No query without the minimum.** A peer answers queries only from a member who has a peer offering the network's minimum. The `peers` table names each peer's member, so any peer can check. Nothing checks, at first, that a peer delivers what it offers. *(Decided)*

## Weaknesses accepted on purpose

Named, and not built against until they are seen. *(Decided)*

| Weakness | What we would do if it is misused |
|---|---|
| In a network of machines that come and go, the reliable peers are only the best of those. Bookkeepers vanish more often and crawls pause more. | None. `owc stats` shows where the line falls, and the admins bring in better machines. |
| One member with many machines that are always on can take many of the places among the reliable peers. | None. A site's bookkeepers and a part's copies belong to different members. |
| Whoever gets hold of one of a member's machines has the member key, and is that member: crawl requests and queries in their name, and for an admin, approvals and removals. That includes a company the member rents a server from. | None. The member asks an admin to remove the old member id and approve a new one. For an admin, an owner takes the admin role away first. A stolen owner's key cannot be undone (see [admin](admin.md)). |
