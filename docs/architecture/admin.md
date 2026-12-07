---
topic: admin
summary: "A network's configuration, its admins, and how peers join and are removed."
decisions: [4, 5, 17, 20]
---

# Admin

A network is a group of peers that share one corpus. Whoever starts it is its first **admin**. A new installation asks to join the main network, the first one, started by this project, by default. *(Decided)*

## The network record

The admins publish a signed, numbered **network record**. It holds the network's configuration. Admins choose every value in it, within the technical limits the program enforces, and the right values are found by running a network.

- its name, and its **rules** in plain words, which the program does not read
- its **capabilities**: whether robots.txt is honoured, and later whether pages are rendered in a browser and whether bot blockers are got past
- its **limits**: the rate per site for one peer, the rate per site for the whole network, and the most pages one crawl may capture
- its **resource minimums and defaults**: for storage, bandwidth, cores, memory and time online, the least a peer must offer, and the amount that setup proposes. Setup shows the defaults and does not print the minimums. An offer below a minimum is refused with a message saying so
- how many copies of the data are kept
- its **claims** and **default principles** (see [flags](flags.md))
- its other settings: how reliable a peer must be to count as reliable, how much storage is kept free, how much computing a peer needs per amount of data, and the limits on queries
- its **member list** and its **admins**

## Admins

What admins do. *(Decided)*

- A person joins by sending an access request with what their peer offers. An admin approves it by signing the peer's key. That signature is the peer's **membership pass**. The newcomer learns of it from `owc status`. There is no email.
- A peer shows its pass when it talks to another peer, and anyone can check it knowing only the admins' keys. Nobody has to look a peer up in the member list. The keys of former admins stay in the network record, so the passes they signed stay valid after they leave.
- An admin can remove a peer from the network, by adding its key to a short signed list of removed peers.
- An admin can make other members admins. So a network can outlive its first admin, who hands the role to others and leaves.
- Admins do all of this with the `owc peers` family of commands.
- Each change is a new version of the network record, signed by an admin. A change names the version it builds on. If two admins publish changes to the same version, the one whose admin key sorts first stands, and the other admin is told to redo theirs on top of it. *(Proposed)*

## Weaknesses accepted on purpose

Named, and not built against until they are seen. *(Decided)*

| Weakness | What we would do if it is misused |
|---|---|
| Admins, and whoever holds an admin's key, control membership, claims and defaults, and so can tip any vote. A former admin's key can still sign passes that check out. | None. Members who see it leave and start another. |
| Members who are gone keep voting by their last principles until an admin removes them. | None. Keeping the list current is part of running a network. |
