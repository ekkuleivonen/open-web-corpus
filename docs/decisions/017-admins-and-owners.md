---
id: 17
title: "Admins and owners"
status: decided
topics: [admin]
summary: "Whoever starts a network is its first owner. Admins approve and remove members, remove content and make other admins. Only an owner changes the network's settings, takes the admin role away, makes an owner or restarts the list of reliable peers, and an owner can only step down while at least one owner remains."
---

# 17. Admins and owners

Whoever starts a network is its first **owner**.

**Admins** approve requests to join, remove members (decision 37), remove content (decision 15), and make other members admins. What a member has done is public under their member id, so an admin can read it before making them one.

**Owners** are admins who can do four things more: change the settings in the network record, take the admin role away from an admin, make an admin an owner, and restart the list of reliable peers when so many of them are lost at once that the list can no longer change ([decision 61](061-watchers-and-the-list.md)). A network can have many owners.

- An admin cannot remove a member who is an admin or an owner.
- Nobody can remove an owner. An owner can only step down, and at least one owner must remain: the last owner cannot step down until they make another admin an owner.

So a network can outlive its first owner, who makes others owners and steps down.

There is no email: newcomers check `owc status`, and admins use `owc member`.
