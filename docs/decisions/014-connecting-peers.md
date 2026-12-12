---
id: 14
title: "How peers connect is benchmarked first"
status: reversed
topics: [networking]
summary: "Reversed by decision 38: peers connect directly, and there are no relays."
---

# 14. How peers connect is benchmarked first

**Reversed.** Decision 38 replaced it: peers connect directly, with no relays for data and no `owc relay`. Decision 38 was itself withdrawn by [decision 78](078-the-network-starts-again.md) when the network started again.

What it said:

How peers connect is benchmarked first, in the lab: relays, direct connections and routing through several peers. Everything, relays included, is built and tested in the lab, and moving machines elsewhere tests only what latency and less reliable connections add. A relay is an ordinary peer started with `owc relay`. The project may run some on every continent, and anyone else can too. Later, a peer may choose its connection mode when joining. Sites always see the fetching peer's address.
