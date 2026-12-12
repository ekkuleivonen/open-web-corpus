---
id: 40
title: "Protecting the connection a peer runs on"
status: decided
topics: [crawling, peers]
summary: "The risks are said at joining, a member states hardware and bandwidth, each peer counts as its own visitor for now, and a peer slows down everywhere when its address is in trouble."
---

# 40. Protecting the connection a peer runs on

A peer fetches over its member's own connection. A block or a "prove you are human" check lands on everyone who shares that connection, and a complaint goes to whoever provides it. The design supports home and university connections, but rate limits and slowdowns cannot guarantee that a site will not block an address or send a complaint.

**Say it plainly at joining.** Setup states the risks, and what the member's choices will use, before the access request is sent.

**A member states hardware and bandwidth.** The program works out the rest, such as how many sites a peer fetches at once and how many pages it renders at once. There is no setting for which kinds of work, so in or out still holds (decision 4). Which sites a peer works on is the one other thing a member sets (decision 41).

**A browser is hardware.** A peer says whether it has a browser it can use, as it says how much memory it has. Work that needs a browser goes to peers that have one.

**One visitor's pace.** A peer sends one site what a single visitor might: one request a second, one at a time, until the network's settings set another ceiling (decision 32). The ceiling does not rise because a network has many peers.

**Each peer is its own visitor, for now.** A site counts visitors by network address, so peers that share one, such as two of a member's machines at home, or many members behind one university or provider address, look like one visitor sending more than one visitor's pace. For now each peer keeps its own pace, and the slowdown below catches a site that shows strain. This is named, not solved: the likely way, once it is seen to matter, is for peers at one address to find each other and split one allowance between them. The same holds for peers of different networks on one machine, since networks do not know about each other.

**Slow down when in trouble.** A peer already slows down for a site that shows strain. When its own address is in trouble, with blocks or "prove you are human" checks from many sites at once, it slows down for every site. The rules for telling that are not settled.
