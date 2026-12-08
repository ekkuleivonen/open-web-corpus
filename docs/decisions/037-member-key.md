---
id: 37
title: "A member has a key of their own"
status: decided
topics: [peers, admin, flags]
summary: "A member key for the person and a group key for their peers, both made from one member secret. One vote per member, however many peers they run."
---

# 37. A member has a key of their own

A member is a person, and has a **member key**. It signs what the person does: crawl requests, queries, flags and principles. A member has one vote, however many peers they run.

A member runs one peer or many. Together they are the member's **group**, and the group has a **group key**. It signs the membership pass of each of the member's peers. Each peer still makes a peer key of its own, which signs its captures and its other work (decision 34).

Both keys are made from one **member secret**, created when the member's first peer starts. It is the one thing a member has to keep safe. Nothing in the two keys shows that they belong together.

An admin approves a member by signing both keys, one of them without seeing it (a blind signature). So the admins know that every group belongs to a member they approved, and that each member has one group. Neither they nor anyone else can tell which group is whose.

What follows:

- A peer's key, its group and its network address are visible to the peers it connects to. They say nothing about what its member asks for, flags or votes.
- A member's crawl requests, flags and principles are public under the member key, as before. Nothing ties them to a peer or a network address.
- Anyone can see which peers form a group, so the network does not treat them as independent of each other.
- A peer is added from a machine that holds the member secret, with a one-time code. The new peer makes its own peer key and the group key signs its pass. No admin is involved and no secret moves.
- Admins remove a member by the member key, and a group by the group key. Removing one does not remove the other.

Not settled: which of the two keys an admin sees, which of a member's machines hold the member secret, and how the minimum to query and a later budget are checked when nobody can tie a member to their group.
