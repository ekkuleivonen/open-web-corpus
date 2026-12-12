---
id: 37
title: "A member has a key of their own"
status: decided
topics: [peers, admin]
summary: "One member key, kept by the member, makes one public id, the member id. An admin sees and signs it, and each peer's pass names it."
---

# 37. A member has a key of their own

**A key is kept, and an id is shown.** A key is a secret that whoever made it keeps. An id is the public name made from it, which others see and check signatures against.

A member is a person in a network, and has one **member key** per network they join. It is made when their first peer joins that network, and it is the one thing a member has to keep safe for that network. Keeping a separate member key per network keeps member ids distinct across networks (though peers that share a machine still share its network address) and keeps theft of one network's key from granting access to another (though a compromised machine still exposes every network key kept on it). One id is made from each key, the **member id**:

- Crawl requests and queries are signed with the member key, and name the member id.
- Each peer's membership pass is signed with the member key, and names the member id.

Each peer still makes a **peer key** of its own, which signs its captures and its other work, and shows a **peer id** (decision 34).

A person asks to join with their member id. An admin sees it and signs it, and that signature puts the member on the member list. The request goes to the admins directly.

What follows:

- **A member id and a network address are known together.** A peer that connects to another sees its peer id, its member id and its network address. Anyone can also read from the `peers` table which peers are whose. We say so plainly.
- One member's peers are not treated as independent of each other.
- **Every peer of a member holds the member key.** So the member can ask and query from any of their machines, and each one is a backup of the key. Keeping those machines safe is the member's own responsibility: whoever holds one of them is that member.
- A peer is added with a one-time code from a peer the member already runs. The new peer makes its own peer key, receives a copy of the member key protected by the code, and gets its pass. No admin is involved.
- An admin removes a member by the member id, and all of the member's peers go with it.
- What a member's peers offer and have done can be added up per member. So the minimum to query can be checked, and a budget later (decision 7).

**What this replaced.** An earlier version made two ids from the member key, a member id and a group id, which nobody could tie together, and had the admin sign the member id without seeing it. That kept what a member asked for apart from their network address. It cost a blind signature, a path through two other peers for everything a member did (decision 39), a member list nobody could write down, and no way to tell which peers were whose. The design chose simpler identity and direct communication over separating a member's activity from their network address, so one id replaced the two.
