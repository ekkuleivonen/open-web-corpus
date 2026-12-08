---
id: 10
title: "Two rate limits"
status: decided
topics: [crawling]
summary: "One per peer per site, counted per network address, and one per network per site."
---

# 10. Two rate limits

Two rate limits: per peer per site, and per network per site. The first is counted per network address, because that is how a site counts visitors: peers that share an address share one allowance (decision 40).
