---
id: 77
title: "A dial-back comes under a one-off key"
status: decided
topics: [networking]
summary: "When a peer checks its reach, the peer it asked calls it back under a key made for that one dial-back, from a fresh port, and the peer that asked knows it by its nonce alone. A dial-back under the asked peer's own peer id was a second connection between the two, and requests between them went over it and were lost."
---

# 77. A dial-back comes under a one-off key

To check its [reach](../glossary.md#reach), a peer asks a peer it is connected to to call it back at an address, and gives it a random nonce. The [dial-back](../glossary.md#dial-back) proves the address can be called: a fresh connection from the asked peer's machine, on a port the asker's router has not seen, reached it and carried the nonce, which only the asked peer had.

**What went wrong.** The asked peer made the dial-back under its own peer id. While it was open, the two peers held two connections to each other. libp2p sends each request on one of the connections to a peer, chosen by the request's number, so a state, line or work request could go over the dial-back. There it was refused, as from a connection made only to check reach, or lost when the dial-back closed. It lost real requests between peers, and made tests fail by chance (issues #164 and #192).

**The change.** The asked peer makes a new key for each dial-back, calls from a small connection of its own that only knows how to dial back, sends the nonce, waits for the answer, and drops the key. The peer that asked matches the dial-back by its nonce, the check it belongs to and that the connection came after the check began, and no longer by the peer id it comes from. So neither peer ever counts a dial-back as a connection to the other.

**What stays the same.** What the check proves, and what the asked peer checks before it calls: that the asker showed a valid membership pass, that the address has the IP the asker's connection comes from, and the limits on how many checks it makes. A dial-back's peer id never shows a membership pass, so it is refused everything but delivering its nonce, one nonce per connection, and it closes once that is answered. A peer that stops ends its dial-backs before it has stopped.

Other ways were weighed and set aside: keeping a dial-back out of what requests may be sent on, which the asker cannot know until the nonce arrives; and sending a request again once when it failed on a dial-back, which leaves the second connection in place.
