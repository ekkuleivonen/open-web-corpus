---
topic: networking
summary: "How peers connect, how what a member does travels, and what others can see of you."
decisions: [37, 38, 39]
---

# Networking

How peers reach each other, and what each of your actions shows to whom. Data moves directly between peers, and what a member does under their member id goes through two other peers first.

## What others can see

A member shows the network two things that nobody can tie together. One is the **member id**, under which what they ask for and how they vote is public. The other is their **group** of peers, whose network addresses other peers see (decision 37).

| Your action | Who learns what |
|---|---|
| Your peer fetches a page | That site: your network address, and how the request presented itself. A site may respond by blocking that address or by showing it more "prove you are human" checks, which also affects ordinary browsing from the same connection. |
| Your peer connects to other peers | Those peers: its peer id, its group id and your network address. Not your member id. |
| Your peer captures a page that prints its visitor's address or city | Every member: that page content, in a capture that names your peer |
| You ask for a crawl of a pattern | That site's bookkeepers, and anyone who queries `crawl_requests`: the pattern, under your member id. Not the peer or the network address it came from. |
| You run a query | The peers that answer parts of it: those parts, and your member id |
| You flag content, or set your principles | The reliable peers, and anyone who queries `flags` or `principles`: the flag, your verdicts, your member id |
| Your peer announces its resources | The reliable peers, and anyone who queries `peers`: what it offers, its group, and how it can be reached |
| Your peer passes on something for another member | Your peer learns nothing of what it says. The first peer on the way sees the network address it came from, and the second sees where it is going. |
| You ask to join | The admins: your group id, and what your peers offer. Not your member id, which they sign without seeing it. |

What a member is interested in is public within the network, under their member id. We do not claim anonymity. What the design keeps apart is the member id and the network address. Other members can see that some member wants something, and that some household runs OWC, and not that the two are the same. *(Decided)*

**Your network address.** Two kinds of onlooker learn it.

- **Sites always see it.** A fetch comes from the member's own connection, and nothing in the network changes that. A member who does not want their home address used runs their peer somewhere else, or behind a VPN of their own. Sites block such addresses more often, so those peers will fail more of their share.
- **Other peers see it too.** Peers connect directly, so every peer yours exchanges data with learns its network address, beside its peer id and its group id. That shows which internet provider you use and roughly where you are, and that you run OWC. *(Decided: see decision 38.)*

## How peers connect

**Directly.** Data moves straight from one peer to another, and nothing carries it in between. There are no relays. *(Decided: see decision 38.)*

**Callable first.** A home router lets a machine inside call out, and lets in only answers to something that went out. So by default nobody can call a peer at home. The program first tries to change that without the member doing anything: it asks the router to open a port, and where the connection gives the peer an address of its own (IPv6) it uses that. A peer that others can call is an **open peer**. `owc status` says whether this peer is open, and what to do if it is not. *(Decided)*

**An open line as the fallback.** A peer that cannot be made open calls out to a few open peers when it starts, and keeps those lines alive. If one drops, it calls another at once. It announces which peers it can be reached through. Others use such a line in three ways. *(Decided: the fallback and its three uses. Proposed: how many lines a peer keeps, and how it announces them.)*

- To send the peer something small, such as a lease or something to pass on.
- To ask it to call back. This always works when the asker is open.
- When neither side is open, to tell each the other's outside address, so that both call at the same moment. Each router sees an outgoing call and lets the other side in as its answer.

**When two peers cannot connect,** whoever wanted the data gets it from another holder. *(Decided)* For that to always work, one of a part's lasting copies sits on an open peer. A reliable peer is not always open, so this is a rule of its own for where copies go (see [storage](storage.md)). *(Proposed)*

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

## How what a member does travels

Whatever a member does under their member id never goes straight from their peer to where it is going: a crawl request, a flag, a change of principles, a query. The receiving peer would see the member id and a network address together. A peer's membership pass is different: it names the group id and never the member id, so a peer shows it directly. *(Decided: see decision 39.)*

- **Two peers in between.** It is sealed in layers, one for each peer on the way. The first sees your network address and not where it is going. The second sees where it is going and not your address. Neither can read it.
- **From different groups.** The sending peer picks the two from different groups, and from a different group than the destination, so no one member sits at two points on the way.
- **Every peer passes these on.** It is a chore nobody declines, and a peer that is not open does it over its open lines. Because every peer does it, the peer that hands one over may have written it or may be passing it on.
- **A short wait.** Where nothing is urgent, as with a crawl request, a flag or a change of principles, the sending peer waits a short random time first. The moment something appears in a public table then says less about where it came from.
- **A query's answer comes back the same way.** This is the one place the path carries more than a few bytes, and an open line is meant for small things: two peers that are not open may not be able to pass a large answer between them. How the two peers are chosen for a query, what it costs, and what limit keeps it bearable, is open. *(Open)*
- **A network too small for such a path.** The path needs peers from three groups besides the sender's. A network of one has none, and a new network has few. What it does until then is open. *(Open)*

Two peers in between is decided. Making the number a setting in the network record, so that a network can raise it, is proposed. *(Proposed)*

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
| In a small network, timing can match a member to a group: a group comes online, and a member's crawl requests start a minute later. | None. It fades as the network grows. |
| The two peers on the way can work together, or belong to one person who was approved twice, and so match a network address to what was sent. | Pass through three peers. |
| A peer can drop what it is given to pass on. | Send by two ways at once, and stop using peers that drop. |
| An open peer on a home connection has a public address that others depend on. Someone with a grudge can flood it, and take the household's connection down with it. | Say so before a peer becomes open, and let a member keep theirs closed. |
