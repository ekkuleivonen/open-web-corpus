---
id: 53
title: "Bot blockers are not got past"
status: decided
topics: [crawling]
summary: "OWC fetches over plain HTTP, and later in a browser, and nothing more. A page behind a bot blocker is captured as it came back and marked so."
---

# 53. Bot blockers are not got past

A peer fetches a page over plain HTTP, and later, where its network turns the capability on, in a browser. It does nothing more to get a page: it never solves a "prove you are human" check, and never hides what it is (decision 32).

A page behind a bot blocker is captured as it came back, and `captures.is_blocked` marks it, so a query can leave it out. How such a response is recognised by fixed rules is an open question; until it is settled, the column is always false.
