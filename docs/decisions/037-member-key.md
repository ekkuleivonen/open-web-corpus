---
id: 37
title: "A member has a key of their own"
status: decided
topics: [peers, admin, flags]
summary: "One member key, kept by the member, makes two public ids: a member id for what they do and a group id for their peers. One vote per member, however many peers they run."
---

# 37. A member has a key of their own

**A key is kept, and an id is shown.** A key is a secret that whoever made it keeps. An id is the public name made from it, which others see and check signatures against.

A member is a person, and has one **member key**. It is made when their first peer starts, and it is the one thing a member has to keep safe. Two ids are made from it, and nothing in them shows that they belong together:

- The **member id** is what the person acts under. Crawl requests, queries, flags and principles are signed with the member key and public under the member id. A member has one vote, however many peers they run.
- The **group id** is what the member's peers carry. A member runs one peer or many, and together they are the member's **group**. Each peer's membership pass is signed with the member key and names the group id.

Each peer still makes a **peer key** of its own, which signs its captures and its other work, and shows a **peer id** (decision 34).

A person asks to join with their group id and what their peers offer. An admin sees that, and signs the group id. The admin also signs the member id, without seeing it (a blind signature). The request shows nothing that other peers do not see anyway, so it goes to the admins directly. So the admins know that every group belongs to a member they approved, and that each member has one group. Neither they nor anyone else can tell which group is whose.

What follows:

- A peer's id, its group id and its network address are visible to the peers it connects to. They say nothing about what its member asks for, flags or votes.
- A member's crawl requests, flags and principles are public under the member id, as before. Nothing ties them to a peer or a network address.
- Anyone can see which peers form a group, so the network does not treat them as independent of each other.
- **Every peer of a member holds the member key.** So the member can ask, flag and query from any of their machines, and each one is a backup of the key. Keeping those machines safe is the member's own responsibility: whoever holds one of them is that member.
- A peer is added with a one-time code from a peer the member already runs. The new peer makes its own peer key, receives a copy of the member key protected by the code, and gets its pass. No admin is involved.
- Admins remove a member by the member id, and a group by the group id. Removing one does not remove the other.

Not settled: how the minimum to query and a later budget are checked when nobody can tie a member to their group.
