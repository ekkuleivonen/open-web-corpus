---
id: 17
title: "Admins and owners"
status: decided
topics: [admin]
summary: "Whoever starts a network is its first owner. Admins approve and remove members, remove content and make other admins. Only an owner changes the network's settings, takes the admin role away or makes an owner, and an owner can only step down."
---

# 17. Admins and owners

Whoever starts a network is its first **owner**.

**Admins** approve requests to join, remove members (decision 37), remove content (decision 15), and make other members admins. What a member has done is public under their member id, so an admin can read it before making them one.

**Owners** are admins who can do three things more: change the settings in the network record, take the admin role away from an admin, and make an admin an owner. A network can have many owners.

- An admin cannot remove a member who is an admin or an owner.
- Nobody can remove an owner. An owner can only step down.

So a network can outlive its first owner, who makes others owners and steps down.

There is no email: newcomers check `owc status`, and admins use `owc members`.
