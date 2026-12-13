---
topic: removal
summary: "What must disappear, what survives, and what a returning peer must check."
decisions: [3, 15, 16, 17, 57]
---

# Removal

**Planned.** A person asking a new question must not see removed content just because the query ran on a different computer. A repair must not bring it back. The same ability to preserve evidence through absences makes it essential to check returning copies.

[One admin acts alone](../decisions/015-policy-not-in-program.md). Their signed removal takes effect at once, without a vote. [The removal stays](../decisions/016-removal-is-the-trace.md): the target, admin, optional reason and crawl requests behind the affected captures. Delete the captures themselves. A page or host also stays blocked from crawling until an admin lifts the removal. Lifting never restores old captures. Removing a member is a [different action](admin.md#checking-a-request); it does not withdraw their contributions. *(Decided)*

## Enforcing it everywhere

**Proposed.** Check the admin’s authority and keep the signed decision and any later lift in the [network record](admin.md#checking-a-request). Immediately exclude affected captures from reads, copies and repair. Cancel affected work, including running queries, rather than quietly changing a snapshot. Block new fetches of removed pages and hosts. Delete records, documents, derived rows and temporary copies. Include partial downloads and any extra stores used for transfer. With shared bytes, remove the affected references without destroying evidence still needed by another permitted capture. Rewrite affected segments without the captures and retire old files as soon as readers have stopped. An access check alone is not deletion.

Use the [exchange of signed changes](admin.md#after-an-absence) to catch up, not the arrival of a notification as proof. A returning peer catches up on authority and removals **before serving anything**, including to its own member. Check even a later lift: delete what the original removal covered before allowing fresh crawls. A delayed copy, a restored disk or an old inventory must not bring content back.

**Open.** A disconnected computer cannot learn a new removal instantly. The [record design](admin.md#after-an-absence) must say how to prove catch-up and when serving must stop if contact is lost. A working path to one stale peer is insufficient. The software cannot erase a dishonest member’s private copy or recall rows already delivered.
