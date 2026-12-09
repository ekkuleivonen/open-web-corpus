---
topic: networking
summary: "How peers connect, and what others can see of you."
decisions: [37, 38, 42]
---

# Networking

How peers reach each other, and what each of your actions shows to whom. Everything goes directly from one peer to another.

## What others can see

A member has one **member id**, and each of their peers shows it. So inside the network, a member id and the network address of that member's peers are known together (decision 37). We do not claim anonymity. *(Decided)*

| Who | What they see of you |
|---|---|
| A site your peer fetches from | Your network address, and how the request presented itself. Not your member id, or which member asked for the crawl. A site may respond by blocking that address or by showing it more "prove you are human" checks, which also affects ordinary browsing from the same connection. |
| Your internet provider | That you run OWC, and which sites your peer fetches from. Not what your peer and other peers say to each other. |
| A peer that yours connects to | Your network address, beside your peer id and your member id. And what you send it: a crawl request if it keeps that site's books, a query if it holds the data. |
| Any member, from the tables | Your member id, your crawl requests, and your peers with what they offer. Not your queries, which are in no table. Not your network address either, unless their peer connects to yours. |
| An admin or an owner | What any member sees, and your access request. |
| Someone outside the network | Nothing from the network. A peer answers only peers that show a pass. |

**Your network address.** Two kinds of onlooker learn it.

- **Sites always see it.** A fetch comes from the member's own connection, and nothing in the network changes that. A member who does not want their home address used runs their peer somewhere else, or behind a VPN of their own. Sites block such addresses more often, so those peers will fail more of their share.
- **Other peers see it too.** Peers connect directly, so every peer yours exchanges data with learns its network address, beside its peer id and its member id. That shows which internet provider you use and roughly where you are, and that you run OWC. *(Decided: see decision 38.)*

**What passes between two peers is encrypted,** so the networks in between see that the two talk, and not what they say. *(Proposed)*

## How peers connect

**Directly.** Data moves straight from one peer to another, and nothing carries it in between. There are no relays. *(Decided: see decision 38.)*

**Callable first.** A home router lets a machine inside call out, and lets in only answers to something that went out. So by default nobody can call a peer at home. The program first tries to change that without the member doing anything: it asks the router to open a port, and where the connection gives the peer an address of its own (IPv6) it uses that. A peer that others can call is an **open peer**. `owc status` says whether this peer is open, and what to do if it is not. When the peer leaves the network, the program closes a port it opened. *(Decided)*

**An open line as the fallback.** A peer that cannot be made open calls out to a few open peers when it starts, and keeps those lines alive. If one drops, it calls another at once. It announces which peers it can be reached through. Others use such a line in three ways. *(Decided: the fallback and its three uses. Proposed: keeping 2 lines, renewing them periodically to hold the connection open, and announcing the active open peers through those open peers.)*

- To send the peer something small, such as a lease. The open peer enforces a small size cap and passes the message into the receiving peer's bounded inbox (with per-sender limits; Part 11 consumes incoming leases and requests). Because the open peer reports who sent a forwarded message, any record whose sender matters—such as a lease—must carry its own signature.
- To ask it to call back. This always works when the asker is open. The open peer forwards only addresses that match the asker's own connection address (so an asker on both IPv4 and IPv6 gets called back on the family it used to reach the open peer), and the receiving peer still checks every address before dialing.
- When neither side is open, to tell each the other's outside address, so that both call at the same moment. Each router sees an outgoing call and lets the other side in as its answer.

**When two peers cannot connect,** whoever wanted the data gets it from another holder. *(Decided)* For that to work, one copy of every part sits on an open peer, where one is willing to hold it. A reliable peer is not always open, so this is a rule of its own for where copies go (see [storage](storage.md)). *(Decided: see decision 42.)*

**How a peer can be reached.** Each peer finds this out soon after it starts and announces it, so the network knows which pairs are worth trying. *(Decided: finding it out and announcing it. Proposed: the kinds below, which will change once we see what the library can tell us about a real connection.)*

| Kind | What it means | Connects directly with |
|---|---|---|
| Open | Others can call it. | Every peer |
| Easy | Not open. Its router shows the same outside address to everyone the peer talks to. Most home routers are this kind. | Open peers, and most easy ones |
| Hard | Not open. Its router shows a different outside address to each destination. Mobile networks, and providers that share one address among many customers, are this kind. | Open peers |

**A changed address.** Many home connections get a new network address now and then. The peer's open lines drop, it calls out again, and it signs and announces the new address. Its peer id and its pass stay the same.

**Starting.** A new peer needs the address of at least one open peer. The program ships with a list, and every peer remembers many others it has seen, so the list matters only the first time a peer starts. *(Proposed)*

**Nothing should depend on machines the project runs.** A member who leaves a machine on at home, behind a router that opens a port, runs an open peer on a home connection. Enough of those can carry a network. A small network may have too few, so at first some open peers are the project's own. *(Proposed)*

The library proposed, libp2p, has a part for each of these: asking the router, finding out whether a peer is open, holding a line open, the call back and the call at the same moment.

## What a network watches

Four numbers say how well direct connections are working. They are not a test to pass once. Any live network wants to know them, and how they change as members come and go. The lab is only the first place they are read, with peers behind imitation home routers of each kind. *(Proposed)*

1. **How many peers are open, easy and hard.** This shows how often the program managed to make a peer open, and how often the fallback is needed.
2. **How often two peers that are not open connect directly,** on the first try and after retries, and how long it takes.
3. **How many tries a read or a copy needs** before it finds a holder that answers.
4. **How much traffic lands on the open peers.** This decides how many of them a network needs.

The first is in the `peers` table, because peers announce how they can be reached. How the other three are recorded, so that a query can read them like everything else, is not designed yet. A command such as `owc stats --24h` would show all four for a stretch of time.

The lab can say what each mix of open, easy and hard peers costs. It cannot say what the mix will be among real members.

## Weaknesses accepted on purpose

Named, and not built against until they are seen. *(Decided)*

| Weakness | What we would do if it is misused |
|---|---|
| A member can learn the network address behind any member id, by having their peer connect to one of that member's peers. | Give peers an id of their own that nobody can tie to the member id, and pass what a member does through other peers. An earlier version of the design did this (decisions 37 and 39). |
| An open peer on a home connection has a public address that others depend on. Someone with a grudge can flood it, and take the household's connection down with it. | Say so before a peer becomes open, and let a member keep theirs closed. |
