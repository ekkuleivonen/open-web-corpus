---
id: 39
title: "What a member does travels through other peers"
status: reversed
topics: [networking, peers]
summary: "Reversed by decision 37 as it now stands: a member has one id, and what they do goes directly."
---

# 39. What a member does travels through other peers

**Reversed.** A member now has one id, which their peers show (decision 37, itself withdrawn by [decision 78](078-the-network-starts-again.md) when the network started again). A member id and a network address are known together, so there is nothing left for a path through other peers to keep apart. Crawl requests and queries go straight to the peers that need them.

What this decision said: whatever a member did under their member id was sealed in layers and passed through two peers of different groups, so that no peer saw a member id beside a network address.
