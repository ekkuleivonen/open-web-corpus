---
topic: removal
summary: "How content leaves a corpus: an admin's removal, what is deleted, the trace that stays, and the blacklist."
decisions: [15, 16, 17, 23]
---

# Removal

Admins decide what to remove. The network does not evict content to make space. The following describes the design; `owc remove` is not yet available.

## Raising a concern

Contact a network admin outside OWC. There is no built-in reporting channel or member vote. A site owner’s request does not automatically stop crawling, and taking a page offline does not remove existing captures. A reporting command is a possible future addition.

Admins inspect the content and apply their network’s policy. [Decision 15](../decisions/015-policy-not-in-program.md) explains why they decide directly rather than through automated rules or voting.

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

Public records expose mistakes but cannot undo them. An owner can revoke the admin role. Members can leave, but neither action restores deleted content.

Admins investigating repeated removals should count decisions, not captures: one host removal may delete thousands of captures. A broad request covering a hosting domain may lead to many removals without ill intent. Member removal requires human judgement.
