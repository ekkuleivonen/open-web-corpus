---
id: 24
title: "Fetch when needed"
status: decided
topics: [peers, storage]
summary: "Nothing is copied to every peer just in case. Reliable peers hold the shared state."
---

# 24. Fetch when needed

Nothing is copied to every peer just in case. An ordinary peer holds its keys, its pass, the admins' ids and its share of the data. The reliable peers hold the shared state, keep each site's books and count the votes.
