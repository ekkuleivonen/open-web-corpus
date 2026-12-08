---
topic: flags
summary: "Claims, principles, flags, votes, removal and the blacklist."
decisions: [15, 16, 37]
---

# Flags

This is the only way content leaves a corpus. No list of forbidden content is built in. The members decide, each through principles set in advance. *(Decided)*

- **Claims.** Part of the network record: a numbered list of the things that can be claimed about content, each with a one-line description. For example: 1, sexual material involving children. 2, intimate material about a person, published without their consent. 5, personal information about the private person asking. A claim is referred to by its number.
- **Principles.** Each member holds one verdict per claim: **for** removal or **against** it. A new member starts with the network's defaults and can change them at any time. Every member's principles are published under their member id, and every change is dated and signed. Every peer of a member holds the member key, so two of their machines can change the same principle at nearly the same moment. Which change stands is open. *(Open)*
- **Flag.** Any member can flag one capture, a page (every capture of that address), or a whole host. A flag carries exactly one claim, by its number, and an optional note of up to 280 characters. The claim is taken as stated.
- **Vote.** A member's vote on a flag is their principle for the flag's claim, as it stands when the flag is counted. Votes are not sent or stored: they are worked out from the published principles, and the `votes` table is computed that way. A member whose peers are all asleep still votes. No person has to look at the content, and no AI is involved. *(Decided: the machine votes on the human's behalf. Proposed: computing votes instead of sending them.)*
- **Result.** One member, one vote, however many peers they run (decision 37). Content is removed when more than half of the members on the member list are for removal.
- **A flag acts at once.** Because votes are computed, the result is known the moment a flag is counted. Under a claim that most members' principles are for, one member's flag removes the content, even a whole host, at once and for good. Under a claim that most are against, nothing happens. This is accepted. The brakes are the claims and defaults the admins choose, and admins removing members who misuse flags. *(Decided)*
- **Later: proof.** The maintainer expects claims and principles to become more nuanced, for instance a flag carrying some proof that members' principles can check. Nothing is designed for that yet.
- **Who counts.** One peer counts each flag: the active bookkeeper of the flagged site, which like every reliable peer holds the member list and everyone's principles. It counts only while it has a quorum, so the two sides of a split cannot both count. It fixes the count once, from what it holds when the flag arrives, publishes the signed result to the reliable peers, and tells the peers holding the content to delete it. The result is final, and any peer can fetch the same principles and check it. *(Proposed)*

When content is removed, every peer that holds it deletes the captures, their text and their rows. Text that a remaining unchanged capture still points to is kept until none does. A peer that was away checks for removals before it serves anything. *(Decided)*

- **The flag is the trace.** It stays after the content is gone, and records what was flagged, under which claim, the votes, and for each removed capture who requested it, which peer fetched it and when. Flags and votes are tables, so anyone can inspect any of them.
- **Removal flags are the blacklist.** A page or host removed by vote is never fetched again, and is skipped inside any later crawl of its site. Removing a single capture does not blacklist its page. *(Decided: the blacklist. Proposed: what each kind of flag covers.)*
- **Admins watch for patterns.** From the flags, admins can see whether one member's crawl requests keep leading to removals, and may remove that member. They count flags, not captures: a single flag on a whole host removes thousands of captures, and a broad crawl request such as a whole hosting domain will be behind many removals without any ill intent. It is people acting on a query, with no mechanism built for it. *(Decided)*

## Weaknesses accepted on purpose

Named, and not built against until they are seen. *(Decided)*

| Weakness | What we would do if it is misused |
|---|---|
| A person approved under more than one member id holds more than one vote. | None beyond the admins' care in approving. A network that admits members by a rule needs an answer. |
| The flagger's claim is not checked, and a flag acts at once. One member can delete a page or a whole host for good under any claim most members are for. | Have flags carry proof that principles can check, or have a few randomly drawn members confirm a claim first. |
| A network that anyone can leave cannot force every copy to be deleted. | None. |
| Flagging under a claim such as "my personal information" publicly ties the flagger's member id to that page. | None planned. |
