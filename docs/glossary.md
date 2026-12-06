# Open Web Corpus: Glossary

*One list of terms for the [overview](overview.md), the [architecture](architecture.md), the [schema](schema.md) and the [decisions](decisions/README.md). Nothing here is built yet.*

**Access request.** What a new peer sends to a network's admins in order to join, with the resources it offers.

**Admin.** A member who can approve requests to join, remove peers, change the network record and make other members admins. Whoever starts a network is its first admin.

**Blacklist.** The pages and hosts a network has removed by vote. They are never fetched again.

**Bookkeeper.** A reliable peer doing a chore for one site: keeping its to-do list, handing out crawl work at the site's rate, counting flags on its content, and knowing which peers hold which part. Each site has about three, one active and the others standing by, worked out from the site's name and the list of reliable peers, with no election. The active one works only while it has a quorum. Every reliable peer is a bookkeeper for some sites.

**Capability.** Something a network does when fetching, set in its network record for all members alike: honouring robots.txt, rendering pages in a browser, getting past bot blockers.

**Capture.** One fetch of one page at one moment: the time, how it was requested, what came back and which peer fetched it. It is complete, or it carries an error saying why not. A page has many captures over time.

**Claim.** One of the numbered things a network lets its members say about content when flagging it, such as "personal information about the private person asking". A network's claims are in its network record.

**Complete.** Said of a capture that came back whole and was read fully. `pages` points only at complete captures.

**Contribution.** The work a peer has done for the network: crawling, storing, answering queries, and for reliable peers also keeping books, holding the shared state and relaying. It is recorded, and may later limit what a member can request. It never buys votes.

**Corpus.** Everything the members of one network hold between them. Only observing the web adds to it.

**Deterministic.** Giving the same output for the same input, every time, on every machine.

**Document.** The text a page returned, or for a rendered page the finished page.

**Element.** One piece of a page's structure, such as a heading, a paragraph or a table cell. Elements are one kind of node in the `dom` table.

**Fingerprint.** A short value computed from some bytes, which changes if they change. OWC uses SHA-256. Segments and texts are named by their fingerprints.

**Flag.** A member's signed statement that a capture, a page or a whole host should be removed, with one claim number and an optional short note. It acts at once: if most peers' principles are for removal under that claim, the content is removed. The flag stays afterwards as the record of what was removed.

**Frontier.** For one site and one round, the pages found and not yet fetched: the bookkeepers' to-do list.

**Host.** One host name under a site, such as `shop.example.com` under `example.com`. Hosts are found by following links, and listed in the `hosts` table.

**Lease.** A short-lived permission to fetch a few pages of one site.

**Main network.** The first network, started by this project. A new installation asks to join it by default.

**Member.** A person in a network, identified by the key of the peer they run. Votes are counted per peer, so someone who runs several peers has several votes.

**Membership pass.** An admin's signature on a peer's key. A peer shows it to prove it belongs, and anyone can check it knowing only the admins' keys.

**Minimum resources.** The least storage, bandwidth, cores, memory and time online a peer must offer to belong to a network and to query it. Each network also sets defaults, which setup proposes.

**Network.** A group of peers that share one corpus and all the work of keeping it, under the configuration its admins set and the votes its members cast.

**Network record.** The signed, numbered configuration of a network: name, rules, capabilities, limits, resource minimums and defaults, claims, default principles, member list and admins.

**Node.** One row of the `dom` table: an element, a run of text or a comment in a parsed page, with its place in the page's tree.

**Note.** A signed statement other than a capture: a request, a flag, a change of principles, a change to the network record. A note goes to the peers that need it and can be fetched from them by anyone.

**Page.** One address on the web with at least one complete capture. Its row in `pages` points at the latest one, and each round that reaches it adds a capture.

**Part.** A share of one site, by address. Every capture of a page goes to the same part, so a page's history stays together.

**Pattern.** An address with optional `*` wildcards, which match anything including slashes. `*.example.com/*` is a whole site, `example.com/docs/*` one path, and an address with no `*` a single page. It decides both what a round captures and which links it follows.

**Peer.** One running copy of OWC. It always belongs to exactly one network, which may have no other members.

**Peer key.** The cryptographic identity a copy of OWC creates on first run. It signs that copy's captures and notes. It is not a name.

**Principles.** A peer's standing verdicts, for or against removal, one per claim. They are published, and they vote on the owner's behalf.

**Quorum.** More than half. A site's active bookkeeper must be able to reach at least one of the other two, making two of three, before it hands out work or counts a flag. Two separate groups cannot both have a quorum, so a split network never has two bookkeepers acting for one site.

**Rate limit.** The most requests per second sent to one site, by one peer and by the whole network. Both are ceilings, and the network slows below them when a site shows strain.

**Registered domain.** The part of a host name that its owner registered, such as `example.com` for `shop.example.com`, worked out with the public list of domain suffixes. It is what a site is.

**Relay.** A peer that passes traffic between other peers, so they do not see each other's addresses. It sees the addresses of the peers that use it, but cannot read what passes. It is an ordinary peer, started with `owc relay`.

**Reliable peer.** A peer measured as online nearly all the time. There are two kinds of peer, reliable and not. Reliable peers keep sites' books, hold the shared state, count votes, and hold the copies that must survive. One that is reachable from outside can also relay.

**Removed list.** The short signed list of peers that admins have removed from a network.

**Request.** A member's signed note asking for one crawl of an address pattern, such as `*.example.com/*` or a single address, with an optional limit on pages and an optional starting page. A file of up to 10,000 patterns can be requested at once. It is the one way anything gets crawled. It is scheduled at once. Crawling again takes a new request.

**Round.** One crawl serving one or more requests, in which each page reached is captured once.

**Sealing peer.** The one reliable holder of a part that packs incoming captures into segments. The other holders copy what it seals, so all copies are identical.

**Segment.** A sealed batch of capture records and their text, within one part of a site. It is the unit that is copied between peers. Each holder builds the rows from the text itself.

**Shared state.** What the reliable peers hold for everyone: the network record with its member list, the list of reliable peers, everyone's principles, the flags and what they removed, and a short summary of every site.

**Site.** A registered domain, such as `example.com`, with every host under it. Requests, rounds, rate limits and storage are organised by site.

**Site summary.** The rows of `hosts` for one site, published by its bookkeepers to the reliable peers when a round finishes.

**Suffix.** The part of a host name that anyone can register under, such as `com` or `co.uk`.

**Vote.** A peer's verdict on a flag, for or against removal: its published principle for the flag's claim, as it stands when the flag is counted. Votes are computed, not sent.
