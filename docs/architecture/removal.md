---
topic: removal
summary: "How content leaves a corpus: an admin's removal, what is deleted, the trace that stays, and the blacklist."
decisions: [15, 16, 17, 23]
---

# Removal

Only a network's admins remove content. This is the only way content leaves a corpus. No list of forbidden content is built in, members do not flag or vote, and the program has no way to ask for a removal. *(Decided: see decision 15.)*

- **A removal.** An admin removes one capture, a page (every capture of that address), or a whole host, with a signed note of their own. It can carry a short text saying why, up to 280 characters.
- **One admin acts alone, and at once.** No second admin has to agree, and nobody is asked. The admin has to look at the content to judge it. No AI is involved.
- **How it travels.** The admin's peer sends the removal to the bookkeepers of the site. The active bookkeeper tells the peers holding the content to delete it, and publishes the removal to the reliable peers. It does this only while it has a quorum. *(Proposed)*
- **What a member can do.** Nothing in the program. A member who finds something that should go reaches an admin outside it. A member who wants a say works toward becoming an admin (see [admin](admin.md)).

When content is removed, every peer that holds it deletes the captures, their text and their rows. Text that a remaining unchanged capture still points to is kept until none does. A peer that was away checks for removals before it serves anything. *(Decided)*

- **The removal is the trace.** It stays after the content is gone, and records what was removed, which admin removed it, their note, and for each removed capture who requested it, which peer fetched it and when. Removals are a table, so anyone can inspect any of them. *(Decided: see decision 16.)*
- **Removals are the blacklist.** A removed page or host is never fetched again, and is skipped inside any later crawl of its site. Removing a single capture does not blacklist its page. *(Decided: the blacklist. Proposed: what each kind of removal covers.)*
- **Lifting a removal.** Another admin can lift one, and the page or host can then be fetched again. Lifting brings nothing back: the content was deleted, and has to be crawled again. *(Decided)*
- **Admins watch for patterns.** From the removals, admins can see whether one member's crawl requests keep leading to them, and may remove that member. They count removals, not captures: one removal of a whole host deletes thousands of captures, and a broad crawl request such as a whole hosting domain will be behind many removals without any ill intent. It is people acting on a query, with no mechanism built for it. *(Decided)*

What a member can do without an admin is decide what their own peers are used for: each peer has site minimums, which say which sites it fetches and keeps (see [crawling](crawling.md)).

## Weaknesses accepted on purpose

Named, and not built against until they are seen. *(Decided)*

| Weakness | What we would do if it is misused |
|---|---|
| One admin can remove anything, a whole host included, for good. | None. Removals are public under the admin's member id, an owner can take the admin role away, and members who disagree leave and start another network. |
| A member who finds something that should go has no way to say so in the program. | Add a way to send an admin a note. |
| A network that anyone can leave cannot force every copy to be deleted. | None. |
