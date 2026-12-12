---
topic: admin
summary: "A network's configuration, its admins and owners, and how members join and are removed."
decisions: [4, 5, 17, 20, 26, 37, 40, 43, 52, 53, 55, 61, 70, 73]
---

# Admin

Whoever creates a network is its first owner. The [planned default](../decisions/020-main-network.md) is to request access to the main network. See the [CLI](cli.md) for the current join procedure.

## Before joining

The design calls for setup to explain the network’s rules and fetching risks before sending a request. Every peer fetches. A site may block its address, affecting everyone sharing the connection. [Running a peer](../running-a-peer.md) explains the resource settings, site minimum and other consequences.

## Keys and identity

A member has a separate key per network. All their peers in that network hold it, so compromising any one exposes their authority, including admin and owner powers. A compromised machine exposes all keys on it. Separate ids do not conceal a shared network address.

Each peer signs captures with its own peer key. The planned one-time code transfers the member key to another peer without a fresh approval. See [decision 37](../decisions/037-member-key.md) for identity and visibility. *(Decided)*

## The network record

A network has a signed, numbered **network record**. It holds the network's configuration. Its owners choose every setting in it, within the technical limits the program enforces, and the right values are found by running a network. The fingerprint of version 1 of the signed network record is the network's **network id**; every later version, membership pass, access request and entry on the removed list names it.

- its name, and its **rules** in plain words, which the program does not read
- its **capabilities**: whether robots.txt is honoured, and later whether pages are rendered in a browser
- its **limits**: the rate per site for one peer, the rate per site for the whole network, the most pages one crawl may capture, and the three limits on one document: its size, and the memory and the time of its parse
- its **resource minimums and defaults**: for storage, bandwidth, cores and memory, the least a peer must offer, and the amount that setup proposes. Setup shows the defaults and does not print the minimums. An offer below a minimum is refused with a message saying so
- its **default site minimum**, which setup proposes for a new peer (see [crawling](crawling.md))
- how many copies of the data are kept
- its settings for the reliable peers: the share of the ranking that counts as reliable (`reliable_one_in`, one peer in three to start with), the two periods their time online is counted over (`long_period_secs` and `short_period_secs`), how long a shift lasts (`shift_secs`, set when the network is created and never changed, because shift numbers are counted from it), and how many watchers a shift has (`watchers`) (see [peers](peers.md))
- how long a shelf's librarians wait before they replace a stuck active one, the most one peer's bandwidth offer may count for when librarians are picked (`bandwidth_cap`, ten times the middle offer on the list), and how heavy a shelf may be before it splits (see [crawling](crawling.md))
- its other settings: how much storage is kept free, how much computing a peer needs per amount of data, the part size that triggers a split and the split timeout (decision 70), and the limits on queries
- its **admins** and its **owners**

## Admins

### Admission and passes

The first peer sends the member id and an optional [note](../decisions/055-an-access-request-carries-a-note.md) of up to 280 characters. Only admins see the note. They see a network address, but must establish identity outside OWC. An admin approves the person once by signing the member id. No rule admits them automatically. Check `owc status` for approval. Peers announce offers after admission.

That signature is the member’s **membership pass**. A peer presents it with the member’s signature on its peer id. Peers can verify both without the member list. The network record retains former admin ids to keep existing passes valid. This also lets a former admin’s key sign new passes that verify.

### Removing a member

An admin signs the member id and the network record version authorising the removal. All peers hold this removed list. The signature remains valid if the admin later loses the role. Each peer refuses the removed member’s peers, requests and queries once it learns of the removal. Other holders retain the captures and replace missing copies. [Removing content](removal.md) is a separate action.

Admins cannot remove other admins or owners. A person with a new key can apply again. Inactivity alone never removes a member: an admin can check `peers` and act manually.

### Changes to the record

Ordinary admissions and removals do not change the network record. An admin can promote a member after reviewing their public requests, contributions and time in the network.

Each signed version makes one kind of change and names its parent version and fingerprint. If valid chains diverge, compare the first conflicting records. An owner at the parent version outranks a non-owner admin. Otherwise prefer the lowest signer id, then the smaller fingerprint. Redo the losing change on the winning chain. *(Proposed)*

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

Peers accept only changes signed by an authorised member. Owners cannot be removed, even after key theft. They can step down only if another owner remains. Keeping the admin role after stepping down is proposed.

## Authority and its limits

Watchers measure availability; [fixed rules](peers.md#assigning-roles) assign work. An owner can sign a new first list of reliable peers if the network cannot recover. An unnecessary restart could also let an owner choose those peers. The restart is visible but the software does not prevent misuse.

An owner can revoke admin privileges but cannot undo removals or invalidate all passes signed by that admin. Members can leave or start another network. [Decision 18](../decisions/018-accepted-weaknesses.md) records the remaining risks.
