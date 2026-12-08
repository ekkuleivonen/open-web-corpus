---
id: 38
title: "Peers connect directly"
status: decided
topics: [networking]
summary: "Data moves straight between peers, with no relays. Every peer is made callable where possible, and one that cannot be keeps a line open to ones that can."
---

# 38. Peers connect directly

Data moves straight from one peer to another. Nothing carries it in between, so there is no relay to build or to run, and no `owc relay`. This replaces decision 14.

Peers therefore see each other's network addresses, and we say so plainly. It is why what a member does is public under an id that nobody can tie to their peers (decision 37), and why what a member does under that id does not travel directly (decision 39).

**Callable first.** A home router lets a peer call out and stops others calling in. The program first tries to make its peer callable without the member doing anything: it asks the router to open a port, and uses an address of the peer's own where the connection gives it one. A peer that others can call is an **open peer**.

**An open line as the fallback.** A peer that cannot be made open calls out to a few open peers and keeps those lines open. Others reach it down such a line: with something small, with a request to call back, or to arrange for both sides to call each other at the same moment, which gets through most home routers.

**When two peers cannot connect,** whoever wanted the data gets it from another holder.

Each peer finds out how it can be reached and announces it, so the network knows which pairs are worth trying.
