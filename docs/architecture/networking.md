---
topic: networking
summary: "How peers connect to each other, relays, and what others can see of you."
decisions: [14]
---

# Networking

How peers reach each other, and what each of your actions shows to whom. The way peers connect is not settled: three candidates are benchmarked first.

## What others can see

| Your action | Who learns what |
|---|---|
| Your peer fetches a page | That site: your network address, and how the request presented itself. A site may respond by blocking that address or by showing it more "prove you are human" checks, which also affects ordinary browsing from the same connection. |
| Your peer connects to other peers | With relays, the relay it goes through: your network address. Other peers: nothing about where you are, unless they run that relay. With direct connections, the peers it talks to. |
| Your peer captures a page that prints its visitor's address or city | Every member: that page content, in a capture that names your peer |
| You ask for a crawl of a pattern | That site's bookkeepers, and anyone who queries `crawl_requests`: the pattern, under your key |
| You run a query | The peers that answer parts of it: those parts, and your key |
| You flag content, or set your principles | The reliable peers, and anyone who queries `flags` or `principles`: the flag, your verdicts, your key |
| Your peer announces its resources | The reliable peers, and anyone who queries `peers` |
| You ask to join | The admins: your peer key and what it offers |

What a member is interested in is public within the network. We do not claim anonymity. *(Decided)*

**Your network address.** Two groups could learn it: the sites a peer fetches, and the other peers.

- **Sites always see it.** A fetch comes from the member's own connection, and nothing in the network changes that. A member who does not want their home address used runs their peer somewhere else, or behind a VPN of their own. Sites block such addresses more often, so those peers will fail more of their share.
- **Whether other peers see it is not settled.** How peers connect is benchmarked in the lab, in N1a, before it is decided. Three candidates: relays; direct connections through home routers, as BitTorrent and IPFS do, which hide nothing but have no bottleneck; and routing through several peers, as I2P does, which hides addresses even from relays but is slower and needs a separate component. If direct connections won, peers would see each other's addresses, and could tie them to crawl requests and principles. Later, a peer may be allowed to choose its connection mode when it joins. That is a choice about how it connects, not about what work it does, so it does not break the in-or-out rule. *(Decided)* Tunnels through relays are preferred, if they can carry the load. *(Decided)*

## If relays are chosen

- **Other peers do not see your address.** Peers talk to each other through tunnels: a connection passes through a relay, encrypted from end to end, so each side sees the relay and not the other's address. This matters because crawl requests, flags and votes are public under a peer's key. If a key could be tied to a home address, a member could be targeted for how their peer voted.
- **The home machine calls out, and nobody calls in.** A peer opens a connection to its relays when it starts and keeps it open. Whatever is meant for that peer travels back down that open connection. Nothing has to be opened or configured on a home router. The relay function is part of the OWC program itself, with no outside service involved.
- **A relay is an ordinary peer** that is reliably online and reachable from outside, started with `owc relay` from the same program. It crawls, stores and computes like any other peer, and also passes traffic for others. A relay sees the addresses of the peers that use it, and cannot read what passes. Relaying counts as contribution. At first the relays are the project's own machines. *(Decided)*
- **Relays around the world.** The project may run relays on every continent once the network has enough use to justify the cost, and anyone else can do the same with one command. *(Decided)*
- **The cost is bandwidth and speed.** Everything that moves between peers passes through a relay, so relays carry all the copying of data. Relay capacity becomes one more resource a network can run short of. The relay built into the library proposed is meant for short, light connections, so a relay for bulk data is something to build.
