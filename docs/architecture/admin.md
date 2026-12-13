---
topic: admin
summary: "Starting a network, admitting a member and checking a peer’s authority."
decisions: [3, 4, 5, 6, 17, 20, 34, 52, 72, 81, 82]
---

# Membership and permissions

**Planned.** Today a person controls one peer at a time. Sharing should let a second person investigate evidence the first collected, without sharing a private key or giving either person control of the other’s computer. They need to know who is asking, which work they have agreed to do and how to withdraw permission.

A member is a person. A peer is one running copy of OWC. An [Iroh connection](networking.md#one-endpoint-per-peer) proves which peer answered. That is not permission to join, read the corpus or act as an admin.

## What needs shared authority

[Two computers trusted by one person](networking.md#permission-to-do-work) can exchange a crawl and its captures without registering that person. The fetching computer still needs permission to use the connection, the receiving computer still needs room and both must know which corpus they are working on. A known peer id does not establish who asked, how many independent people asked or whether someone can remove a page.

- **Local:** how much disk, bandwidth and computing to offer, whether there is room now and which outside services this computer may use. Do not replicate a settings file to solve these problems.
- **Shared work:** a request’s scope and remaining allowance, a site’s pace, which captures belong to a snapshot and what must be removed. These rules apply regardless of how people register.
- **Between people:** who can speak for whom, admit someone, set shared policy and remove content. A person with three computers is still one requester for a [site minimum](../decisions/041-site-minimums.md).

**Open for review — [which powers need roles?](https://github.com/ekkuleivonen/open-web-corpus/discussions/238)** Compare granting specific powers with the standing owner and admin roles below. Who may pass a power on, withdraw it or replace a lost key? Which settings need a shared decision at all? Changing who can join, remove content or keep working during a split needs a decision. A shared Iroh Docs write capability alone does not answer these questions.

## Who may do what

These rules are **Decided** ([17](../decisions/017-admins-and-owners.md), [52](../decisions/052-an-admin-approves-every-member.md)). Roles belong to members, not machines.

| Who | Authority |
|---|---|
| Anyone | Start a network as its first owner, or ask to join one. |
| Member | Add or retire their own peers, offer resources, set a site minimum, request crawls and, if at least one peer offers the [minimum](../decisions/006-shared-by-default.md), query. |
| Admin | Also approve members, remove ordinary members, make members admins, [remove content](removal.md) and lift removals. An admin cannot remove an admin or owner. |
| Owner | Also change settings, revoke admin privileges and make an admin an owner. Nobody can remove an owner. An owner can step down only if another remains. |

The rest of this page is one **Proposed** implementation for sharing between people. It is not a prerequisite for the [first exchange](../decisions/081-sharing-work.md).

## Identifying a member

When establishing a membership history, make an Ed25519 [member key](../glossary.md#member-key) distinct from the [peer key](peers.md#peer-key). The public member id survives replacing a computer. Sign a founding statement naming the first owner and a fresh random value. Bind the statement to the [network id](networking.md#permission-to-do-work) and check its fingerprint independently of the contact supplying it. This lets anyone check where the network record starts without contacting the founder. A local folder name is never proof of identity.

The member signs a **peer grant** binding the network id, member id and peer id. A second computer makes its own peer key; the member checks its id and signs a new grant. This requires neither another admin approval nor moving a private key. An earlier lab capture remains verifiable, but a new grant cannot make it a member’s past contribution.

Keep the member key for deliberate actions such as granting a peer or exercising an admin role. Ordinary exchanges must not need that key online.

A lost peer key means replacing that peer. A copied key lets someone act with its authority until revocation. Member key custody and recovery need a decision before enrolment; a peer key alone must never be enough to replace the member. In particular, reapplying under a new identity cannot recover a sole owner’s powers.

## Joining

1. Obtain an invitation through a trusted channel. Check the network id independently of the contact that answers. The planned [main network](../decisions/020-main-network.md) supplies a default invitation, not automatic admission. No invitation contains a private key or grants access by possession.
2. Before making contact, explain the service choices and exposure of network addresses to peers and relays. Before applying, show the rules, minimum resources and what others learn: ids, peer links, platform, version, offers, region, site minimum, availability and sleep patterns. Explain public crawl requests, fetching for others, retained copies, removals and which peers see a query. Let the person decline.
3. The applicant signs an application for this network and a grant for their first peer. The contact checks that the authenticated endpoint is the peer named in the grant. An applicant may only obtain joining information, submit a bounded application or check its own result. A contact can pass it on but cannot approve it unless its member is an admin. If no admin receives it, distinguish pending delivery from rejection and let the applicant retry.
4. An admin signs approval of the particular member and application. Check the approval and grant against the network record, then admit the peer. A retry must find the same result. Expired contact details can be replaced without changing the application or admitting a different key.

## Checking a request

Keep a small replicated **network record**: the founding statement, approvals, grants and their revocations, role changes, shared settings in use and signed [removals and lifts](removal.md). Retain past authority to check old signatures. Contacts, availability, application traffic, captures and SQL belong elsewhere.

Give each subsequent signed change a distinct purpose label, network id, author, target and reference to the prior authority it uses. Sign unambiguous bytes. Save the change before confirming it. Keep a copy on another peer when possible; distinguish a local write from a change other peers have confirmed. Validate the chain from the founding statement rather than trusting whoever sent it.

- For a live request match the authenticated endpoint to an active grant and member in this network. Check the operation against their current rights. For a forwarded action check its original signature too. The requesting peer signs crawl requests under its grant, including the network, member, request id and scope. Admin decisions require the member key itself. A peer cannot confer on itself the right to add another peer or act as an admin.
- Revoking a grant ends that peer’s access, not its process. Removing an ordinary member invalidates **all** their grants, including on open connections. Recheck when accepting work and before releasing results. Never reinstate old grants by replaying an approval. Keep earlier capture signatures independently verifiable.
- Stopping a peer does none of these things. Other peers continue without an admin present. Only a new privileged decision needs the appropriate member to act.

## After an absence

Trade summaries of signed changes with surviving peers. Fetch missing predecessors, check signatures and authority, and persist verified changes before advertising them. Repeated or out-of-order delivery must give the same result. A returning peer must be able to obtain the changes needed to check its own status without first gaining corpus access. Apply [removals](removal.md) before serving. Several reachable peers can all have missed the same removal. Neither their agreement nor the age of a file proves completeness. A lone network that has always had one peer and a returning peer that can reach nobody are different cases.

**Open — [network record and recovery](https://github.com/ekkuleivonen/open-web-corpus/discussions/238).** Signatures prove authorship, not that no change is missing. Specify how peers establish a current view, including after a split. Two owners might each step down believing the other remains. An admin might approve someone concurrently with losing that role. Do not accept conflicting authority, roll back a known revocation or serve while required checks are unresolved. Test the rule against both a first peer lost for good and one merely cut off. A rule requiring every member online, a permanent signer or a human repair step cannot pass. Settle the availability cost with the maintainer before adopting a rule that changes what members can do during a split.
