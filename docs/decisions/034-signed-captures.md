---
id: 34
title: "Every capture is signed"
status: decided
topics: [peers, storage]
summary: "The capture record has one fixed CBOR encoding. Its SHA-256 is the capture id, and the peer signs it with Ed25519 under a fixed label."
---

# 34. Every capture is signed

Every peer makes an Ed25519 key pair on its first run. The private half is its **peer key**, which never leaves the machine. The public half is its **peer id**, the peer's identity. The planned [Iroh endpoint](082-iroh-transport.md) uses the same public bytes as its `EndpointId`. This identifies the signer, not the member or their permissions.

A capture record has exactly one encoding: deterministic CBOR, a map with small integer keys in ascending order, definite lengths, and absent values left out. Headers are a list of name and value byte strings in the order they were received, so repeated headers survive. Times are whole nanoseconds since 1970 in UTC. The record carries the fingerprint of its document, never the document itself.

The **capture id** is the SHA-256 of that encoding. The peer signs the label `owc:capture:v1` followed by the encoding, so a signature on a capture cannot be passed off as a signature on anything else the key signs. Signatures are checked strictly.

The store keeps the encoding and the signature exactly as they were made. The columns of the `captures` table are built from them, so the tables can be rebuilt and the evidence never changes. `flags` and `flagged` also read the kept document, through the flagger the peer runs (decision 59).
