---
id: 10
title: "Two rate limits"
status: decided
topics: [crawling]
summary: "One per peer per site, and one per network per site. Peers that share a network address each count as their own visitor, for now."
---

# 10. Two rate limits

Two rate limits: per peer per site, and per network per site. Each peer counts as its own visitor, even when it shares a network address with other peers ([decision 40](040-protecting-the-connection.md)).
