---
id: 14
title: "How peers connect is benchmarked first"
status: decided
topics: [networking]
summary: "Relays, direct connections and routing through several peers are measured in the lab before one is chosen."
---

# 14. How peers connect is benchmarked first

How peers connect is benchmarked first, in the lab: relays, direct connections and routing through several peers. Everything, relays included, is built and tested in the lab, and moving machines elsewhere tests only what latency and less reliable connections add. A relay is an ordinary peer started with `owc relay`. The project may run some on every continent, and anyone else can too. Later, a peer may choose its connection mode when joining. Sites always see the fetching peer's address.
