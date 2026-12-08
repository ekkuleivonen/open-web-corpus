# Open Web Corpus: Glossary

*One list of terms for the [overview](overview.md), the [architecture](architecture/README.md), the [schema](schema.md) and the [decisions](decisions/README.md). Nothing here is built yet.*

Each term has up to three things under it:

- what it is
- **It is not**: what it gets confused with
- **Use instead of**: other words for the same thing. The heading is the one word we use. If a word you are about to write appears on one of these lines, write the heading instead.

Terms are in alphabetical order.

One rule runs through the names: a **key** is kept secret by whoever made it, and an **id** is shown to others.

## Access request

What a person's first peer sends to a network's admins in order to join: its group id and the resources it offers, with the member id sealed inside. An admin approves it by signing the group id, and the member id without seeing it.

- **It is not** a crawl request, which asks for a crawl.
- **Use instead of:** application, sign-up, join request.

## Address

What the documents call a URL: where one page is found, such as `https://example.com/docs/intro`. Column names in the tables keep `url`.

- **It is not** a network address, which is the internet address of a computer. It is not a link either: a link is found inside a page and points to an address.
- **Use instead of:** URL, URI, web address.

## Admin

A member who can approve requests to join, remove members and groups, change the network record and make other members admins. Whoever starts a network is its first admin.

- **It is not** someone who removes content. Content leaves only by a vote. An admin does not own the corpus either.
- **Use instead of:** founder, owner, moderator.

## Blacklist

The pages and hosts a network has removed by vote. They are never fetched again.

- **It is not** written in advance. Nothing is on it until a flag has removed it. It is not the removed list either, which holds the ids of removed members and groups.
- **Use instead of:** blocklist, denylist, forbidden list.

## Bookkeeper

A reliable peer doing a chore for one site: keeping its to-do list, handing out crawl work at the site's rate, counting flags on its content, and knowing which peers hold which part. Each site has about three, one active and the others standing by, worked out from the site's name and the list of reliable peers, with no election. The active one works only while it has a quorum.

- **It is not** a third kind of peer, and it is not chosen by anyone. Every reliable peer is a bookkeeper for some sites. It has no say over content, votes or membership.
- **Use instead of:** coordinator, leader, tracker, scheduler, master.

## Capability

Something a network does when fetching, set in its network record for all members alike: honouring robots.txt, rendering pages in a browser, getting past bot blockers.

- **It is not** a choice a peer makes. A member does everything its network does, or does not join. Whether a peer has a browser it can use is a fact about the machine, like its memory, and work that needs one goes to peers that have one.
- **Use instead of:** feature, option, mode, per-peer setting.

## Capture

One fetch of one page at one moment: the time, how it was requested, what came back and which peer fetched it. It is complete, or it carries an error saying why not.

- **It is not** a page. A page is an address, and it has many captures over time. A failed fetch is a capture too.
- **Use instead of:** snapshot, crawl result, observation, fetch record.

## Claim

One of the numbered things a network lets its members say about content when flagging it, such as "personal information about the private person asking". A network's claims are in its network record, and a claim is referred to by its number.

- **It is not** checked by anyone, and it is not a vote. The flagger says it, and the members' principles answer it.
- **Use instead of:** category, reason, label.

## Complete

Said of a capture that came back whole and was read fully. `pages` points only at complete captures.

- **It is not** a promise that the server sent the real page. A "prove you are human" page that came back whole is complete. Telling the two apart by fixed rules is an open question.
- **Use instead of:** successful, ok, valid.

## Contribution

The work a member's peers have done for the network: crawling, storing, answering queries, passing on what other members do, and for reliable peers also keeping books and holding the shared state. It is recorded per group, and may later limit what a member can request.

- **It is not** money, and it never buys votes.
- **Use instead of:** credit, reputation, score, karma, stake.

## Corpus

Everything the members of one network hold between them. Only observing the web adds to it.

- **It is not** the whole web, and it is not one member's data. Nobody has a private share of it.
- **Use instead of:** dataset, index, archive, database.

## Crawl

The work of serving one or more crawl requests for a site: it starts from a page, follows links that match the pattern, and captures each page it reaches once. A page crawled three times was part of three crawls.

- **It is not** on a timer, and it does not repeat. Crawls of many sites run at the same time.
- **Use instead of:** round, run, pass, cycle, sweep.

## Crawl request

A member's note, signed with their member key and public under their member id, asking for one crawl of an address pattern, with an optional limit on pages and an optional starting page. A file of up to 10,000 patterns can be requested at once. It is the one way anything gets crawled, and it is scheduled at once. `owc crawl` makes one.

- **It is not** a query, which is SQL and reads what is already there. It is not a schedule either: crawling again takes a new crawl request. It is not an HTTP request, which a peer sends to a site when it fetches a page.
- **Use instead of:** request, job, crawl job, order, subscription, collection.

## Deterministic

Giving the same output for the same input, every time, on every machine.

## Document

The text a page returned: the response body after any compression is undone, and before any decoding of characters. For a rendered page, the finished page.

- **It is not** an image or other media, and it is not one of this project's own documents.
- **Use instead of:** payload, raw page, blob.

## Element

One piece of a page's structure, such as a heading, a paragraph or a table cell.

- **It is not** every row of `dom`. Runs of text and comments are rows too. The word for any row of `dom` is node.
- **Use instead of:** tag.

## Fingerprint

A short value computed from some bytes, which changes if they change. OWC uses SHA-256. Texts are named by their fingerprints, and segments by the fingerprint of their capture ids.

- **It is not** a way to recognise a browser or a person.
- **Use instead of:** hash, checksum, digest.

## Flag

A member's statement, signed with their member key and public under their member id, that a capture, a page or a whole host should be removed, with one claim number and an optional short note. It acts at once: if most members' principles are for removal under that claim, the content is removed. The flag stays afterwards as the record of what was removed.

- **It is not** a vote, and it is not a message to the admins. Nobody reviews it.
- **Use instead of:** report, complaint, takedown request, removal request.

## Format

How a kept document is read: `html`, `xml`, `json`, `csv`, `tsv` or `unparsed`. Decided at capture, from the bytes where they prove it, otherwise from the media type.

- **It is not** the media type. The two are recorded side by side, and differ when a server declares the wrong one.
- **Use instead of:** detected type, sniffed type, actual type.

## Frontier

For one site and one crawl, the pages found and not yet fetched: the bookkeepers' to-do list.

- **It is not** a table. Its size is the `pending` column of `crawl_requests`.
- **Use instead of:** queue, backlog, crawl list.

## Group

One member's peers, taken together. Each peer's membership pass names its group, so anyone can see which peers belong together, and the network does not treat them as independent of each other.

- **It is not** a network. It does not show whose it is either: nothing ties a group id to a member id.
- **Use instead of:** fleet, household, team.

## Group id

The public name of a member's group, made from the member key. Each peer's membership pass names it, and an admin's signature on it shows the group belongs to an approved member.

- **It is not** the member id. Nobody can tell that the two belong together, which is the reason for having both.
- **Use instead of:** group key, peers key, fleet id.

## Host

One host name under a site, such as `shop.example.com` under `example.com`. Hosts are found by following links, and listed in the `hosts` table.

- **It is not** a site, and it is not a computer. A peer that holds data is a holder, not a host.
- **Use instead of:** subdomain, hostname.

## Lease

A short-lived permission to fetch a few pages of one site, at a set pace.

- **It is not** a standing assignment. A lease not returned in time goes to another peer.
- **Use instead of:** ticket, task, assignment, work order.

## Main network

The first network, started by this project. A new installation asks to join it by default.

- **It is not** the only network. Anyone can start another with the same program.
- **Use instead of:** official network, default network, global network, mainnet.

## Media type

The type a server declares for a response, such as `text/html` or `application/json`. It is recorded, and helps decide the format, but never decides what is kept.

- **It is not** the format, which is how the bytes were actually read.
- **Use instead of:** content type, MIME type, declared type, announced type.

## Member

A person in a network, known to it by their member id. A member has one vote, and runs one peer or many.

- **It is not** a peer. The member is the person, and a peer is a copy of the program that they run. A member has no account, name or email.
- **Use instead of:** user, participant, operator, account.

## Member id

The public name of a member, made from their member key. Their crawl requests, queries, flags and principles are public under it, and an admin's signature on it shows the member was approved.

- **It is not** shown by the member's peers when they connect, and nothing ties it to a peer or a network address. It is not the group id.
- **Use instead of:** user id, account, username, member public key.

## Member key

The secret a member keeps. It is made when their first peer starts, and every one of their peers holds a copy. Two ids are made from it, the member id and the group id. It signs what the member does, and the membership passes of their peers.

- **It is not** shown to anyone. Others see only the two ids. It cannot be replaced either: whoever holds it is that member, so keeping their machines safe is the member's own responsibility.
- **Use instead of:** member secret, seed, recovery phrase, master key, password.

## Membership pass

What shows that an id belongs to a network. A member's is an admin's signature on their member id. A peer's is a signature on its peer id that checks against its group id, together with an admin's signature on that group id. Anyone can check either knowing only the admins' ids.

- **It is not** a password or a secret. It can be shown to anyone. A peer's pass does not name its member.
- **Use instead of:** certificate, token, invite, credential, licence.

## Minimum resources

The least storage, bandwidth, cores and memory a peer must offer, and the least time it must be online, to belong to a network and to query it. Each network also sets defaults, which setup proposes.

- **It is not** checked, at first, against what a peer actually delivers. Time online is measured, and what a peer loses by falling below its minimum, beyond the chores of a reliable peer, is not settled. It is not a budget either: it limits what you must give, not what you may ask.
- **Use instead of:** quota, entry fee, requirement.

## Network

The peers that share one corpus and all the work of keeping it, under the configuration its admins set and the votes its members cast.

- **It is not** something a peer can be without. A peer on its own is a network of one, and a peer belongs to one network at a time.
- **Use instead of:** cluster, swarm, community, federation.

## Network record

The signed, numbered configuration of a network: name, rules, capabilities, limits, resource minimums and defaults, claims, default principles and admins.

- **It is not** part of the program. Each network writes its own.
- **Use instead of:** config, manifest, charter, constitution, genesis file.

## Node

One row of the `dom` table: an element, a run of text or a comment in a parsed page, with its place in the page's tree.

- **It is not** a computer in the network. That is a peer.

## Normal form

The one spelling an address is given before a crawl checks whether it has seen it: host name in lowercase, no default port, no `#fragment`, query settings sorted, tracking settings and session ids removed. The rules are in [crawling](architecture/crawling.md). Two addresses with the same normal form are the same page.

- **It is not** a guess that two pages have the same content. Case in the path, a trailing slash and `www.` are left as written.
- **Use instead of:** canonical URL, normalized URL, cleaned URL.

## Note

A signed statement other than a capture: a crawl request, a flag, a change of principles, a change to the network record. A note goes to the peers that need it and can be fetched from them by anyone. A member's note, which is public under their member id, reaches them through two other peers, never directly.

- **It is not** the free text on a flag, which is always called "the flag's note". A vote is not a note either, because votes are computed.
- **Use instead of:** message, event, transaction.

## Open file

The file a part's newest captures are written to before they are sealed into a segment. A capture counts as recorded once it is flushed there. Queries can read it at once.

- **It is not** a segment: it grows, and a segment never changes.
- **Use instead of:** log, journal, write-ahead log, buffer.

## Open peer

A peer that other peers can call. The program tries to make every peer one without the member doing anything, by asking the home router to open a port. A peer that is not open calls out to a few open peers and keeps those lines open, so that it can still be reached.

- **It is not** a reliable peer. One is about being called, the other about being online, and a peer can be either without the other.
- **Use instead of:** reachable peer, callable peer, public peer, listening node.

## Page

One address on the web with at least one complete capture, whose latest complete capture is not a redirect. Its row in `pages` points at that capture, and each crawl that reaches it adds a capture.

- **It is not** a capture, and it is not a site. An address that has only ever failed, or that now redirects, has captures and no page.
- **Use instead of:** resource, entry, URL record.

## Part

A share of one site, by address. Every capture of a page goes to the same part, so a page's history stays together.

- **It is not** a segment. A part is made of many segments. It is not a component of the program either, which the parts list numbers.
- **Use instead of:** shard, partition, bucket.

## Pattern

An address with optional `*` wildcards, which match anything including slashes. `*.example.com/*` is a whole site, `example.com/docs/*` one path, and an address with no `*` a single page. It decides both what a crawl captures and which links it follows.

- **It is not** a regular expression, and there is no separate way to name a host, a path or a single page.
- **Use instead of:** filter, glob, scope, seed list.

## Peer

One running copy of OWC. It always belongs to exactly one network, which may have no other members, and to one member's group.

- **It is not** a person. That is a member. It is not a server with special standing either: every peer runs the same program.
- **Use instead of:** node, client, instance, machine, worker.

## Peer id

The public name of a peer, made from its peer key. It is on every capture the peer made, and other peers see it beside the peer's network address.

- **It is not** a name anyone chose, and it says nothing about who runs the peer.
- **Use instead of:** node id, username, peer public key.

## Peer key

The secret a copy of OWC makes on its first run and never shares. It signs that copy's captures and the other work it does as a peer.

- **It is not** the member key, which signs what the member does. A peer holds both.
- **Use instead of:** node key, machine key, peer private key.

## Principles

A member's standing verdicts, for or against removal, one per claim. They are published under the member id, and they vote on the member's behalf.

- **It is not** the network's rules, which are plain words in the network record that the program does not read. A member does not decide flag by flag either: their principles are set in advance.
- **Use instead of:** preferences, stance, voting profile.

## Quorum

More than half. A site's active bookkeeper must be able to reach at least one of the other two, making two of three, before it hands out work or counts a flag. The two sides of a split cannot both have a quorum, so a split network never has two bookkeepers acting for one site.

- **It is not** about members' votes. It concerns only a site's bookkeepers.
- **Use instead of:** majority, consensus.

## Rate limit

The most requests per second sent to one site, by one peer and by the whole network. Peers that share a network address share the first. Both are ceilings, and the network slows below them when a site shows strain.

- **It is not** a limit on members. Nothing limits how much a member requests or queries yet.
- **Use instead of:** throttle, politeness delay, crawl delay.

## Registered domain

The part of a host name that its owner registered, such as `example.com` for `shop.example.com`, worked out with the public list of domain suffixes. It is what a site is.

- **Use instead of:** root domain, apex domain, base domain.

## Reliable peer

A peer measured as online nearly all the time. Reliable peers keep sites' books, hold the shared state, count votes, and hold the copies that must survive.

- **It is not** a rank that admins hand out. It is measured, and a peer that stops being reliable loses the chores by itself. There are two kinds of peer, reliable and not, and no others. It is not an open peer either: that is about being called, not about being online.
- **Use instead of:** server, supernode, full node, core peer, validator.

## Removed list

The short signed list of member ids and group ids that admins have removed from a network.

- **It is not** the blacklist, which holds pages and hosts removed by vote.
- **Use instead of:** ban list, kick list, revocation list.

## Sealing peer

The one reliable holder of a part that packs incoming captures into segments. The other holders copy what it seals, so all copies are identical.

- **It is not** a bookkeeper, and it holds no more of the data than the other holders do.
- **Use instead of:** writer, primary, packer.

## Segment

A sealed batch of capture records and their text, within one part of a site, named by the fingerprint of its capture ids in order. It is the unit that is copied between peers. Each holder builds the rows from the text itself. Once sealed it never changes, except when a vote removes something from it.

- **It is not** a part. A part is a series of segments.
- **Use instead of:** chunk, block, file, batch.

## Sequence number

A capture's place within its part: 1, 2, 3 and so on, with no gaps. It is kept beside the signed record, not inside it.

- **It is not** part of the capture's identity. The capture id does not depend on it.
- **Use instead of:** offset, index, position.

## Shared state

What the reliable peers hold for everyone: the network record, the member list, the list of reliable peers, everyone's principles, the flags and what they removed, and a short summary of every site.

- **It is not** the corpus, and it is not copied to every peer. An ordinary peer fetches what it needs from it.
- **Use instead of:** metadata, control plane, ledger, global state.

## Site

A registered domain, such as `example.com`, with every host under it. Crawl requests, crawls, rate limits and storage are organised by site.

- **It is not** a host. `shop.example.com` is a host of the site `example.com`. It is not always one publisher's website either: a domain that hosts many people's pages, such as `wordpress.com`, is one site.
- **Use instead of:** domain, website.

## Site summary

The rows of `hosts` for one site, published by its bookkeepers to the reliable peers when a crawl finishes.

- **It is not** updated while a crawl is running. Progress is in `crawl_requests`.
- **Use instead of:** site stats, site index, host metadata.

## Suffix

The part of a host name that anyone can register under, such as `com` or `co.uk`.

- **Use instead of:** TLD, top-level domain, extension.

## Text check

The rule that decides whether a response is kept: its document must have no control bytes. It looks at the bytes, never at the media type.

- **It is not** the format, which is decided only for documents that pass.
- **Use instead of:** binary check, text detection.

## Vote

A member's verdict on a flag, for or against removal: their published principle for the flag's claim, as it stands when the flag is counted.

- **It is not** cast, sent or stored. It is worked out from principles. It is counted per member, however many peers they run.
- **Use instead of:** ballot, poll.
