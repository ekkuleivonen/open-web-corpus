---
topic: removal
summary: "How content leaves a corpus: an admin's removal, what is deleted, the trace that stays, and the blacklist."
decisions: [15, 16, 17, 23]
---

# Removal

A network’s admins decide what content leaves its corpus. An admin’s removal is the only designed way content leaves; content is not evicted to make room. Each admin can remove content alone, without another admin’s agreement. These are the design rules; `owc remove` is not built yet. See the [README](../../README.md) for available features.

## Raising a concern

A member or site owner who wants content removed must reach an admin of the network outside OWC. The program has no way to send a removal request, and specifies no contact channel. Members do not flag or vote on content. A member who wants authority to make removals can seek the admin role; [admin](admin.md) explains how admins are appointed. *(Decided: see [decision 15](../decisions/015-policy-not-in-program.md).)*

A site owner’s request does not itself halt crawling. Each network’s owners choose whether to honour `robots.txt`; the software enforces rate limits in every network. Taking a page off the web does not remove captures already held. An admin decides whether to remove them under that network’s policy. *(Decided)*

The software has no legal or moral rules or built-in list of forbidden content. Admins apply their judgement and must look at content to judge it; AI has no part in that decision. Earlier proposals used flags, claims and votes, but admins could already control the claims, defaults and membership and thereby tip the result. Giving admins the removal decision makes that authority explicit. *(Decided)*

## Making a removal

An admin signs a removal of one capture, a page or a whole host. The removal may carry a short explanation, the removal’s note, of up to 280 characters. No second approval or consultation is required: the admin’s decision takes effect at once. Delivery and deletion still depend on reaching the holders. *(Decided)*

| Target | Content deleted | Effect on later crawls |
|---|---|---|
| Capture | The named capture | Its page may be fetched again. |
| Page | Every capture of that address | The page is skipped. |
| Host | The host’s captures | The host is skipped. |

Deletion and the blacklist are decided. The exact coverage of each target, including removing one capture without blacklisting its page, is proposed.

The admin’s peer sends the removal to the site’s librarians. The active librarian tells the holders to delete the content and publishes the removal to the reliable peers. It acts only while it has a quorum. *(Proposed)*

Every peer holding removed content deletes the captures, their text and their rows. A peer that was away checks for removals before serving anything. This applies to peers participating in the network: OWC cannot force a departed peer to delete its copy. A removal therefore cannot guarantee deletion of every copy outside the network’s control. *(Decided)*

## What remains

The removal stays after the content is deleted. It records what was removed, which admin removed it and the removal’s note, if any. For each removed capture, it records the crawl requests behind it, who requested it, which peer fetched it and when. Members can inspect this in the `removals` and `removed_captures` tables in the [schema](../schema.md). *(Decided: see [decision 16](../decisions/016-removal-is-the-trace.md).)*

Removed pages and hosts form the blacklist and are skipped in later crawls. Another admin can lift a removal so that the page or host may be fetched again. Lifting restores no content: deletion is permanent, and a new crawl is needed. Removing content and [removing a member](admin.md#admins) are separate actions; removing a member leaves their captures in the corpus. *(Decided)*

## Reviewing an admin’s actions

A removal is public under the admin’s member id, but publication does not prevent an admin from deleting anything, including a whole host. An owner can take away the admin role; that does not restore deleted content. Members who disagree can leave and start another network. No further protection against an admin’s removal decision is built into the design. *(Decided)*

Admins can query removals to see whether one member’s crawl requests repeatedly lead to them, and may remove that member. Count removals rather than deleted captures: one host removal may delete thousands of captures. A broad crawl request, such as a whole hosting domain, may lead to many removals without ill intent. People judge the pattern; there is no automatic mechanism. *(Decided)*

Members can also set which sites their own peers fetch and keep through their [site minimum](crawling.md). That choice does not remove content from the network. *(Decided)*

A possible later addition is a way to send an admin a note about content. It is named as a remedy if the lack of a request channel becomes a problem, and provides no channel today. *(Decided)*
