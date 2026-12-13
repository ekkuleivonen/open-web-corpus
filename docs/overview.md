# What we want to build

Open Web Corpus (OWC) is an open-source project for a shared, queryable collection of the public web. We want people to spend more time investigating their questions and less time building the machinery to collect evidence.

This is an account of the design and its ambitions. It uses the present tense to explain what the intended network does. Today one peer crawls, stores and queries on its own. There is no network to join yet. For what you can use today, start with the [README](../README.md) and [getting started](getting-started.md).

## Why share web data?

How are companies changing what they say about AI training in their terms of service? To answer that across 5,000 companies, you need to collect the terms, keep earlier versions and compare them. Someone looking at cancellation policies needs many of the same pages.

We want a student, journalist or small business to be able to investigate questions like these without first building a crawler or paying for the storage and computing alone. If members keep copies on different computers, they needn’t rely on one organisation to preserve the collection.

Much of what we’ll want to know about the world in ten years is on the web today. We just don’t know yet which questions we’ll ask.

Our ambition for 2036 is that anyone can investigate web data at scale, with an AI agent’s help if they wish. OWC provides evidence. People draw their own conclusions.

## Sharing the work

For those 5,000 companies, we might want to collect the terms on the same day, keep ten years of changes or compare them without downloading ten years of documents. Each calls for a different [way to share the work](architecture/README.md#what-should-improve-with-more-peers). Once the terms are in the corpus, the next person can investigate cancellation policies without asking those sites for the same evidence again.

Imagine asking your home computer to crawl a site from your laptop. Once the home computer has accepted the crawl, you close the laptop. Later it reconnects and keeps a copy of what the home computer collected. Now you can switch the home computer off and check the original signatures, read the documents and query your copy. This is the first exchange we want to make work. It tests a local query on a copy, not yet a query spread over several computers.

Each running copy of OWC is a *peer*. Set how much [space, bandwidth and computing](architecture/peers.md#sharing-capacity) it can contribute. The computer doing the work has the last word on whether it has room. A refusal should tell you what ran out. It should never silently cost you an older capture.

### How two computers meet

[Iroh](architecture/networking.md) connects peers by their public keys. You don’t have to change your home router. If the computers cannot connect directly, a relay can carry their encrypted traffic. Members can run relays themselves. The network doesn’t need a particular company or the computer that started it. If there is no working path, OWC tells you it has lost contact.

Recognising a computer and trusting it to do something are different decisions. Knowing how to reach a peer does not give you permission to use its connection or read its data. Your own computers can trust each other explicitly without a service that registers people.

### Collecting and keeping pages

Ask for a single page, a path or a whole site. A [crawl](architecture/crawling.md) follows links that match your pattern, so it can miss pages that nothing links to. You can set a page limit. Requests share capacity and site rate limits, and a new request is needed for each revisit.

OWC keeps what the server sent, when and how it was fetched. A page built by JavaScript may contain little useful text until browser rendering is available. A recognised bot challenge is recorded and flagged rather than bypassed.

Fixed parsers turn HTML, JSON and CSV into tables. Members cannot insert other datasets, annotations or query results. No AI rewrites the observations. If storage fills up, crawling stops rather than discarding older captures. Pages disappearing from the web do not erase their history here.

### Asking questions

Every member who meets the network’s minimum contribution can query the entire corpus with read-only SQL. The peers holding the data do as much of the computation as possible. A count across a million pages can return just one number. You can also export rows within the [query limits](architecture/queries.md#limits-and-failures).

A query can return no matches even when the pages you want exist on the web. Check [coverage, freshness and provenance](schema.md#coverage-freshness-and-provenance) before drawing conclusions. A new capture may appear before its parsed rows.

OWC is designed for analysis in seconds to minutes, not instant keyword search. Focusing on particular sites reduces the work. Your peer needs to account for all the data the question depends on, not just the computers that answered. If it cannot, the [query](architecture/queries.md#one-answer-from-many-peers) fails and identifies what was missing. Three copies of a capture still count once.

## What members agree to share

The ambition extends beyond your own computers. Anyone can start a network. A *member* is a person who can run several peers. The same work should spread among them automatically, with work that needs continuous availability going to peers with a good record of staying online.

The [standing membership rules](architecture/admin.md) call for an admin to approve each person, not each computer. The [planned default](decisions/020-main-network.md) is to ask to join a network started by the project’s maintainer. We need to establish human identity and permissions before opening a network to others, not before sharing the first capture.

Every member contributes storage, bandwidth and computing power. Every peer fetches pages, including pages requested by others. You set your offer subject to the network’s minimums. A [site minimum](glossary.md#site-minimum) lets you require several members to request a site before your peer works on it. Your own requests always qualify.

Sites see your peer’s network address. A site blocking it can affect everyone sharing your connection. Other members can learn your peers’ addresses, region, resources and sleep patterns. A relay operator can see when computers communicate and how much data passes between them. Members can see who requested a crawl, and peers that answer part of your query see that part and who asked. See [joining](architecture/admin.md#joining) for the planned disclosures and [running a peer](running-a-peer.md) for today’s risks.

## Public pages and network policy

OWC collects text people can read without logging in or paying. Public availability defines the software’s scope; it does not grant permission to crawl a particular site. People disagree about how public pages should be collected. Each network’s owners decide whether to honour `robots.txt`. Rate limits apply to every network. A site owner’s request does not itself halt the crawler; the network’s admins decide how to respond.

Each network sets its own content policy. An [admin](glossary.md#admin) can remove content without a vote. Members can see [what was removed](network/requirements.md#removal), by whom and any reason given. An owner can revoke admin privileges but cannot restore deleted data. Owners can step down, but nobody can remove them.

If you disagree with the rules, you can choose another network or start your own. The [MIT licence](../LICENSE) also lets you build a service or business on OWC.

## The tradeoffs behind the design

Sharing the work has costs, and the design names them rather than hiding them.

A network aims to keep three copies of each capture on different members’ peers. Owners can change that target. When too few peers are willing to hold a site, it keeps fewer, and a peer that leaves with the only copy takes that data out of the network. Copies cannot recover the earlier evidence once every copy is lost: fetching again observes a new moment.

Every site has a rate limit for the whole network. Any situation in which the network could exceed it, such as a network split in two for a long time, is named in the design.

Trust is another limit. A dishonest peer can invent a capture, return a false count or overstate its resources. It cannot forge another member's signed request, capture or removal. Approving members limits who enters, but does not prove their honesty. The design names possible remedies and waits for observed problems before building them. Those remedies are not protections members have now.

We need real use to learn what crawl delays, contribution levels and query costs are practical. The [requirements](network/requirements.md) say what the network must do, the [architecture](architecture/README.md) distinguishes the design from what works today, and the [decisions](decisions/README.md) explain the choices behind them.

## What we can learn from others

| Project | What it teaches us |
|---|---|
| Common Crawl | Public web data is useful to many people. Querying page content still takes substantial engineering, and one organisation chooses the crawl. |
| Internet Archive | Preserving the web matters, and brings legal pressure on the organisation doing it. |
| ArchiveTeam Warrior | Volunteers can share fetching when the work and coordination are clear, even with central storage. |
| YaCy | Decentralisation needs a useful service that people want to use. |
| Federated social networks | Communities can make different choices on shared software, and people can move between them. |

Success means people use the technology, in one network or many. We can assess its usefulness through coverage—sites, pages, history and freshness—and truthfulness: keeping what the server sent, identifying who observed it, producing repeatable tables and answering queries correctly. A network nobody uses will not build the corpus we hope to preserve.
