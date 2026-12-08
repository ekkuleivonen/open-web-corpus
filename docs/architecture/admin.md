---
topic: admin
summary: "A network's configuration, its admins, and how members join and are removed."
decisions: [4, 5, 17, 20, 37, 40]
---

# Admin

A network is the peers that share one corpus. Whoever starts it is its first **admin**. A new installation asks to join the main network, the first one, started by this project, by default. *(Decided)*

## The network record

The admins publish a signed, numbered **network record**. It holds the network's configuration. Admins choose every value in it, within the technical limits the program enforces, and the right values are found by running a network.

- its name, and its **rules** in plain words, which the program does not read
- its **capabilities**: whether robots.txt is honoured, and later whether pages are rendered in a browser and whether bot blockers are got past
- its **limits**: the rate per site for one peer, the rate per site for the whole network, and the most pages one crawl may capture
- its **resource minimums and defaults**: for storage, bandwidth, cores and memory, the least a peer must offer, and the amount that setup proposes. Also the least time a peer must be online, which is measured and not asked. Setup shows the defaults and does not print the minimums. An offer below a minimum is refused with a message saying so
- how many copies of the data are kept
- its **claims** and **default principles** (see [flags](flags.md))
- its other settings: how reliable a peer must be to count as reliable, how much storage is kept free, how much computing a peer needs per amount of data, and the limits on queries
- its **admins**

## Admins

What admins do. *(Decided)*

- A person joins by sending an access request from their first peer: its group id and what it offers, with the member id sealed inside. Before it is sent, setup states the risks of fetching from this connection (decision 40). An admin approves it by signing the group id, and the member id without seeing it (a blind signature). The newcomer learns of it from `owc status`. There is no email. *(Decided: see decision 37.)*
- The request goes to the admins directly. It shows a group id beside a network address, which other peers see anyway, and never the member id.
- The admins do not write the member list. A member id joins it when the reliable peers first see it with an admin's signature, and leaves it when an admin removes it. *(Proposed. Open: how a new member id reaches every reliable peer, and how the count of a flag names the member list it was counted against.)*
- Because the member id is signed unseen, the admins know that every group belongs to a member they approved, and that each member has one group. They cannot tell which group is whose, and neither can anyone else.
- Those signatures are what the **membership passes** rest on. What a member does under their member id carries the admin's signature on that id. A peer shows its pass when it connects to another peer: a signature on its peer id that checks against its group id, and the admin's signature on that group id. Anyone can check either knowing only the admins' ids. Nobody has to look an id up in the member list. The ids of former admins stay in the network record, so the passes they signed stay valid after they leave.
- An admin can remove a member, by adding the member id to a short signed list of removed ids. The member's vote, crawl requests, flags and queries stop. An admin can remove a group the same way, by its group id, and its peers are then refused. Removing one does not remove the other, because nobody knows which group is whose.
- An admin can make other members admins. An admin signs with their member key, and is known by their member id. So a network can outlive its first admin, who hands the role to others and leaves.
- Admins do all of this with the `owc members` family of commands.
- Each change to the network record is a new version of it, signed by an admin. Approving and removing do not change it. A change names the version it builds on. If two admins publish changes to the same version, the one whose member id sorts first stands, and the other admin is told to redo theirs on top of it. *(Proposed)*

## Weaknesses accepted on purpose

Named, and not built against until they are seen. *(Decided)*

| Weakness | What we would do if it is misused |
|---|---|
| Admins, and whoever holds an admin's key, control membership, claims and defaults, and so can tip any vote. A former admin's key can still sign passes that check out. | None. Members who see it leave and start another. |
| Members who are gone keep voting by their last principles until an admin removes them. | None. Keeping the list current is part of running a network. |
| A removed member's peers stay in the network, and a removed group's member stays a member. | None. The peers only do work the network hands them, and the member cannot bring a new group. |
