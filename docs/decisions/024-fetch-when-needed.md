---
id: 24
title: "Fetch when needed"
status: decided
topics: [peers, storage]
summary: "Nothing large is copied to every peer just in case. Every peer holds the small things it needs to find the others, and reliable peers hold the rest of the shared state."
---

# 24. Fetch when needed

Nothing large is copied to every peer just in case. A peer holds its keys, its pass, the admins' ids and its share of the data, and fetches the rest when it needs it. The reliable peers keep each shelf's catalogue.

One kind of thing is small and needed by every peer: what it takes to find the others. So every peer holds the newest announcement of every peer, the ranking in force and the watchers' notes of the last few shifts, the list of reliable peers it works out from them, and the map of shelves ([decision 66](066-every-peer-announces-itself.md)).
