---
topic: admin
summary: "A network's configuration, its admins and owners, and how members join and are removed."
decisions: [4, 5, 17, 20, 26, 37, 40, 43, 52, 53, 55, 61, 70]
---

# Admin

A network is the peers that share one corpus. Whoever starts it is its first **owner**. A new installation asks to join the main network, the first one, started by this project, by default. *(Decided)*

## The network record

A network has a signed, numbered **network record**. It holds the network's configuration. Its owners choose every setting in it, within the technical limits the program enforces, and the right values are found by running a network. The fingerprint of version 1 of the signed network record is the network's **network id**; every later version, membership pass, access request and entry on the removed list names it.

- its name, and its **rules** in plain words, which the program does not read
- its **capabilities**: whether robots.txt is honoured, and later whether pages are rendered in a browser
- its **limits**: the rate per site for one peer, the rate per site for the whole network, the most pages one crawl may capture, and the three limits on one document: its size, and the memory and the time of its parse
- its **resource minimums and defaults**: for storage, bandwidth, cores and memory, the least a peer must offer, and the amount that setup proposes. Setup shows the defaults and does not print the minimums. An offer below a minimum is refused with a message saying so
- its **default site minimum**, which setup proposes for a new peer (see [crawling](crawling.md))
- how many copies of the data are kept
- its settings for the reliable peers: the share of the ranking that counts as reliable (`reliable_one_in`, one peer in three to start with), the two periods their time online is counted over (`long_period_secs` and `short_period_secs`), how long a shift lasts (`shift_secs`, set when the network is created and never changed, because shift numbers are counted from it), and how many watchers a shift has (`watchers`) (see [peers](peers.md))
- how long a shelf's librarians wait before they replace a stuck active one, and before they bring in a new third, the most one peer's bandwidth offer may count for when librarians are picked (`bandwidth_cap`, ten times the middle offer on the list), and how heavy a shelf may be before it splits (see [crawling](crawling.md))
- its other settings: how much storage is kept free, how much computing a peer needs per amount of data, the part size that triggers a split and the split timeout (decision 70), and the limits on queries
- its **admins** and its **owners**

## Admins

What admins do. *(Decided: see decisions 17, 37 and 52.)*

- **Approve.** A person joins by sending an access request from their first peer. It carries their member id and an optional short note, up to 280 characters, that only admins see: who they are, or why they want to join. Nothing else is in it: what their peers offer is whatever those peers announce once they are in. *(Decided: see [decision 55](../decisions/055-an-access-request-carries-a-note.md).)* Before it is sent, setup states the risks of fetching from this connection (decision 40). An admin approves it by signing the member id, and that signature puts the member on the member list. The newcomer learns of it from `owc status`. There is no email.
- **An admin approves a person, once.** Every member is approved by an admin. No rule admits people in an admin's place. The request shows a member id beside a network address. How an admin knows whose member id it is happens outside the program.
- **Passes.** The admin's signature on a member id is the member's **membership pass**. A peer's pass is a signature on its peer id made with its member's key, together with the admin's signature on that member id. A peer shows its pass when it connects to another peer, and anyone can check it knowing only the admins' ids. The ids of former admins stay in the network record, so the passes they signed stay valid after they leave.
- **Remove a member.** An admin signs the removal of a member id, naming the network record version it was made under, which goes on a short removed list that every peer holds. Because it names that version, it stays valid even if the admin who signed it later loses the admin role. The member's crawl requests and queries stop, and all their peers are refused. What they asked for stays in the corpus, and the copies their peers held are made again from the other holders. An admin cannot remove a member who is an admin or an owner.
- **Clear out members who are gone.** Nothing removes a member whose peers have not been seen for a long time. An admin finds them with a query on `peers` and removes them by hand.
- **Remove content.** Only admins can (see [removal](removal.md)).
- **Make other members admins.** What a member has done is public under their member id: their crawl requests, what their peers offer and have done, and how long they have been a member. An admin reads that and decides. An admin signs with their member key, and is known by their member id.
- Admins do all of this with the `owc member` and `owc remove` commands.
- Each change to the network record is a new version of it, making one kind of change at a time and signed by whoever may make that change: an owner for the settings, and for the lists of admins and owners whoever the table below allows. Approving and removing members do not change it. A change names the version and fingerprint it builds on. If two valid chains diverge, compare at the first version where they differ: an owner at the parent version beats a non-owner admin, then the signer whose member id sorts first stands, breaking equal-signer ties by the smaller record fingerprint, and the other branch is redone on top of it. *(Proposed)*

## Owners

An owner is an admin who can do four things more. *(Decided: see decision 17.)*

| | Member | Admin | Owner |
|---|---|---|---|
| Ask for crawls, query, set their own peers' site minimum | yes | yes | yes |
| Approve and remove members | | yes | yes |
| Remove content | | yes | yes |
| Change the network record's settings | | | yes |
| Make a member an admin | | yes | yes |
| Take the admin role away | | | yes |
| Make an admin an owner | | | yes |
| Restart the list of reliable peers | | | yes |

- The lists of admins and owners are in the network record. Peers accept a change to either list only when it is signed by someone the table allows.
- **Nobody can remove an owner. An owner can only step down, and at least one owner must remain.** The last owner cannot step down until they make another admin an owner. So a network can have many owners, can never lock itself with zero owners, and can outlive its first, who makes others owners and steps down.
- An owner who steps down is still an admin. *(Proposed)*
- **Admins and owners have no part in who does the network's chores.** Watchers measure which peers are online, and fixed rules pick every role from that (see [peers](peers.md)). The one exception is the restart: when so many reliable peers are lost at once that the list can no longer change, the network cannot recover by itself, and an owner signs a new first list of reliable peers. *(Decided: see decision 61.)*

## Weaknesses accepted on purpose

Named, and not built against until they are seen. *(Decided)*

| Weakness | What we would do if it is misused |
|---|---|
| Admins, and whoever holds an admin's key, control membership and what is removed. A former admin's key can still sign passes that check out. | None. Members who see it leave and start another. |
| An owner who turns bad, or whose key is stolen, stays an owner for good. | None. Members who see it leave and start another. |
| An owner can restart the list of reliable peers when no disaster has happened, and so name the reliable peers. | None. Every peer sees that it happened. |
| A removed person can make a new member key and ask to join again. | None beyond the admins' care in approving. |
| A removal takes a moment to reach every peer. Until then a peer still accepts the removed member's peers. | None. |
