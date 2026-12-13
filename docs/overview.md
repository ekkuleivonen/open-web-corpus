# What we want to build

What did a company promise its customers when they signed up three years ago? Its website can tell you what it promises today. To compare the two, someone had to keep the earlier page.

Open Web Corpus (OWC) is open-source software for collecting public web text and investigating it with SQL. Our ambition for 2036 is that anyone can investigate the public web at scale, with an AI agent’s help if they wish. OWC provides evidence. People draw their own conclusions.

## What you can do on one computer

[Run a peer](getting-started.md), ask it to crawl a page or a site, then query what it kept. A peer is one running copy of OWC. You can read the original text, search the links, inspect failed attempts and compare versions. Ask again for a new crawl when you want to revisit the site. Keeping the old version lets you ask a question you didn’t have when you collected it.

The [README](../README.md) covers what works today. Everything below describes the planned network. There is no network to join yet.

## Why share web data?

Imagine a journalist collecting the terms of 5,000 companies to investigate AI training. A consumer group later wants to know which companies made it harder to cancel. Both need much of the same evidence. Today each group might build its own collection. By the time the second group starts, some of those terms may have disappeared.

We want the consumer group to be able to start with the journalist’s evidence, even if the journalist never anticipated that question.

- **Collect more.** Divide thousands of sites among computers to collect the terms closer together in time. Computers in different places may also see different public versions. [Comparing regions](architecture/crawling.md#where-a-page-was-fetched) is an idea to explore.
- **Keep more history.** Spread the collection across disks. Keep copies on computers unlikely to go offline together, so that losing one computer needn’t lose the evidence or interrupt everyone’s work.
- **Ask bigger questions.** Let the computers with the documents compare versions in parallel. Some questions that exhaust one machine’s memory or take too long could finish when divided among many.
- **Reuse the work.** Another member can investigate cancellation without fetching those pages again. A later crawl adds another point in time. The next question can use both.
- **Take part with an ordinary computer.** Contribute within your limits. A laptop with little disk space could help answer questions about the sites it holds and ask questions about the whole collection.

Much of what we’ll want to know about the world in ten years is on the web today. We just don’t know yet which questions we’ll ask.

## Sharing the work

The first exchange we plan to build needs only one person and two computers. Ask your home computer to crawl a site from your laptop. Once it accepts, close the laptop. Later, reconnect and keep a copy of what it collected. Switch the home computer off and check the original signatures, read the documents and query your copy. This demonstrates a local query on a copy. Answering one question across several computers comes later.

### Collecting and keeping pages

Ask for a single page, a path or a whole site. A [crawl](architecture/crawling.md) follows links that match your pattern, so it can miss pages that nothing links to. You can set a page limit. Requests share capacity and site rate limits. More computers don’t raise those limits.

OWC keeps what the server sent, when and how it was fetched. A page built by JavaScript may contain little useful text until browser rendering is available. A recognised bot challenge is recorded and flagged rather than bypassed.

Fixed parsers turn HTML, JSON and CSV into tables. Members cannot insert other datasets, annotations or query results. No AI rewrites the evidence. If storage fills up, crawling stops rather than discarding older captures.

### Asking questions

Every member who meets the network’s minimum contribution can query the entire corpus with read-only SQL. The peers holding the data do as much of the computation as possible. A count across a million pages can return just one number. You can also export rows within the [query limits](architecture/queries.md#limits-and-failures).

A query can return no matches even when the pages you want exist on the web. Check [coverage, freshness and provenance](schema.md#coverage-freshness-and-provenance) before drawing conclusions. A new capture may appear before its parsed rows.

OWC is designed for analysis in seconds to minutes. Your peer needs to account for all the data the question depends on, not just the computers that answered. If it cannot, the [query](architecture/queries.md#one-answer-from-many-peers) fails and identifies what was missing. Three copies of a capture still count once.

### How two computers meet

[Iroh](architecture/networking.md) connects peers by their public keys. You don’t have to change your home router. If the computers cannot connect directly, a relay can carry their encrypted traffic. Members can run relays themselves. The network doesn’t need a particular company or the computer that started it.

Knowing how to reach a peer does not give you permission to use its connection or read its data. Your own computers can trust each other explicitly. Each computer enforces its own [limits on space, bandwidth and computing](architecture/peers.md#sharing-capacity). A refusal should tell you what ran out.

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
