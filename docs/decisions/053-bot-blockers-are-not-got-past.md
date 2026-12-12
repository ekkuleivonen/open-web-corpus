---
id: 53
title: "OWC does not bypass bot blockers"
status: decided
topics: [crawling]
summary: "OWC fetches over plain HTTP, and later in a browser, and nothing more. A page behind a bot blocker is captured as it came back and flagged `blocked`."
---

# 53. OWC does not bypass bot blockers

A peer fetches a page over plain HTTP, and later, where its network turns the capability on, in a browser. It does nothing more to get a page: it never solves a "prove you are human" check, and never hides what it is (decision 32).

A page behind a bot blocker is captured as it came back. The flagger flags it `blocked`, so `pages` never points to it (decision 59).
