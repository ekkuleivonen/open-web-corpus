# Open Web Corpus: Glossary

These terms describe the design. See the [README](../README.md) for current features. Use each heading for the corresponding OWC concept. Alternative names below do not restrict unrelated uses, code or quoted output. A **key** is secret; an **id** is public.

## Access request

A request to join a network, sent by a person’s first peer. It contains the member id and an optional note of up to 280 characters visible only to admins. It does not include the peer’s resource offer.

- **Use instead of:** application, sign-up, join request.

## Address

The URL of a page, such as `https://example.com/docs/intro`. SQL uses `url`. A link points to an address. A network address identifies a computer instead.

- **Use instead of:** URL, URI, web address.

## Admin

A member who can approve requests to join, remove members, remove content and make other members admins.

- **It is not** an owner, who can also change the network's settings and take the admin role away. An admin does not own the corpus.
- **Use instead of:** moderator, maintainer.

## Announcement

A peer’s signed statement of its peer id, member id, reach, resource offer and storage use. Every peer keeps the [newest valid announcement](architecture/peers.md#announcements) for each peer. Watchers measure availability separately.

- **Use instead of:** advertisement, peer record, heartbeat, profile.

## Blacklist

The pages and hosts a network's admins have removed. They are never fetched again, unless an admin lifts the removal.

- **It is not** written in advance. Nothing is on it until a removal has put it there. It is not the removed list either, which holds the ids of removed members.
- **Use instead of:** blocklist, denylist, forbidden list.

## Board

What a reliable peer shows to peers looking for work: one posting for each site it is the active librarian of that has room for more fetching peers. A free peer watches some boards and is told when they change.

- **It is not** sent to every peer, and it is not shared state. Only the peers watching a board see it.
- **Use instead of:** job queue, work queue, notice board, marketplace.

## Bot blocker

A challenge intended to keep programs out. OWC records the response rather than bypassing it. Recognised challenges get the `blocked` flag.

- **Use instead of:** bot wall, challenge page, captcha page, anti-bot.

## Call-back

A direct connection made when an open peer sends a small request down another peer’s open line asking it to call back. The open peer holding that line carries the request, not the resulting data connection.

- **It is not** simultaneous dial, where both peers call at once.

## Capability

A network-wide choice about fetching, such as honouring `robots.txt` or rendering pages in a browser. The network record sets policy. Whether a particular peer has a browser is a separate question.

- **Use instead of:** feature, option, mode.

## Capture

One fetch of one page at one moment: the time, how it was requested, what came back and which peer fetched it. It may carry flags saying why it is not the real page.

- **It is not** a page. A page is an address, and it has many captures over time. A failed fetch is a capture too.
- **Use instead of:** snapshot, crawl result, observation, fetch record.

## Capture id

The SHA-256 fingerprint of a capture record’s deterministic CBOR encoding. The record names its document’s fingerprint, while the peer’s signature is kept beside the record. Moving a capture to another part or changing its sequence number does not change its id ([decision 34](decisions/034-signed-captures.md)).

## Catalogue

The record a shelf’s librarians maintain for its sites: crawl requests, to-do lists, leases, parts, holders and segments. Each librarian keeps a copy. The catalogue tracks work and storage, not the page text.

- **Use instead of:** books, ledger, index, site state.

## Connection

In the desktop app, the way to reach one peer in one network on one computer, directly or through SSH. A saved connection remembers the computer, network and expected ids. Only one connection can be active at a time.

- **It is not** a connection between two peers. Disconnecting the desktop app does not stop a peer.

## Contribution

The work a member's peers have done for the network: crawling, storing, answering queries, and for reliable peers also keeping catalogues and holding the shared state. Every peer names its member, so it can be added up per member, and may later limit what a member can request.

- **It is not** money.
- **Use instead of:** credit, reputation, score, karma, stake.

## Control socket

The local socket a running peer listens on, inside a private directory in its data folder, so `owc` commands on the same machine can talk to it.

- **It is not** a network port, and no other machine can reach it directly. With SSH, the connection to the socket is made on the peer’s computer.
- **Use instead of:** IPC socket, admin socket, daemon socket, RPC socket.

## Corpus

Everything the members of one network hold between them. Only observing the web adds to it.

- **It is not** the whole web, and it is not one member's data. Nobody has a private share of it.
- **Use instead of:** dataset, index, archive, database.

## Crawl

The work of serving one or more crawl requests for a site: it starts from a page, follows links that match the pattern, and captures each page it reaches once. A page crawled three times was part of three crawls.

- **It is not** on a timer, and it does not repeat. Crawls of many sites run at the same time.
- **Use instead of:** round, run, pass, cycle, sweep.

## Crawl request

A member’s signed request for one crawl of an address pattern, optionally with a page limit and starting address. Several requests can share a crawl. See [request matching](architecture/crawling.md#joining-and-finishing-a-crawl).

- **Use instead of:** request, job, crawl job, order, subscription, collection.

## Data folder

The local folder where OWC keeps network folders and the selected network. On Linux and macOS it defaults to `~/.local/share/owc`, using `HOME`; an explicit `--data` selects another folder for a command. The desktop app uses the default ([decision 74](decisions/074-one-data-folder.md)).

## Desktop app

The window a member opens on their own computer to see and use their network: the same things `owc` commands do, shown on screen. It talks to a running peer over its control socket. The member chooses a peer on this computer or one reached through SSH. Until that peer answers, the window shows only the start page.

- **It is not** a peer, and closing it does not stop one. It is not a web page that others can reach.
- **Use instead of:** GUI, graphical interface, app, frontend, dashboard.

## Deterministic

Giving the same output for the same input, every time, on every machine.

## Dial-back

The call a peer makes back to another peer that asked it to check its reach, to the address the asker named, carrying the nonce the asker gave. It is made under a key made for that one dial-back, from a fresh port, and closes once the nonce is answered.

- **It is not** a call-back, which connects two peers to work together. A dial-back carries nothing but its nonce.
- **Use instead of:** probe connection, dialback, reach probe connection.

## Diary

The peer’s private record of events, durations and related ids. Its [two rotating files](architecture/peers.md#diary-files-and-lines) stay local. The network does not collect them.

- **Use instead of:** event log, trace, telemetry, metrics.

## Document

The text a page returned: the response body after any compression is undone, and before any decoding of characters. For a rendered page, the finished page. Its characters are the `text` of its row in `documents`.

- **It is not** an image or other media, and it is not one of this project's own documents.
- **Use instead of:** payload, raw page, blob.

## Element

One piece of a page's structure, such as a heading, a paragraph or a table cell.

- **It is not** every row of `dom`. Pieces of text and comments are rows too. The word for any row of `dom` is node.
- **Use instead of:** tag.

## Fingerprint

A short value computed from some bytes, which changes if they change. OWC uses SHA-256. Documents are identified by their fingerprints, and segments by the fingerprint of their capture ids in order.

- **It is not** a way to recognise a browser or a person.
- **Use instead of:** hash, checksum, digest.

## Fixed list

A list of reliable peers that no longer changes when late watchers’ notes arrive. Under the proposed rule, a list becomes fixed when two-thirds of its shift’s watchers name it in their notes or it ages beyond the retained shifts. The network’s first list and an owner’s restart list are fixed from the start. A shelf’s librarians are determined by the last fixed list, rather than a list still subject to change ([decision 61](decisions/061-watchers-and-the-list.md)).

## Flag

A reason a capture may not contain the requested page. The fetcher records at most one failure flag. The flagger can add others at read time. `pages` excludes flagged captures. See the [schema](schema.md#captures).

- **Use instead of:** error, tag, incomplete. A capture with no flags is unflagged, never complete, successful or valid.

## Flagger

The fixed rules that add flags from a capture’s status, headers and text. All of a rule’s conditions must hold. Its version number rises whenever any capture’s flags could change ([decision 59](decisions/059-the-flagger.md)).

- **It is not** a score or a model, and it is not the parsers. It adds flags and never changes rows.
- **Use instead of:** classifier, detector, rules engine, filter.

## Format

How a kept document is read: `html`, `xml`, `json`, `csv`, `tsv` or `unparsed`. Decided at capture, from the bytes where they prove it, otherwise from the media type, otherwise from an address that ends in `.csv` or `.tsv`.

- **It is not** the media type. The two are recorded side by side, and differ when a server declares the wrong one.
- **Use instead of:** detected type, sniffed type, actual type.

## Former admin

A member id that used to be on a network's admin list. Former admins stay in the network record so membership passes they signed while they were admins remain valid.

- **It is not** a current admin: a former admin's peer cannot remove members, remove content, make new admins, or see access requests unless made an admin again, though passes signed with their key stay valid.
- **Use instead of:** ex-admin, retired admin, past admin.

## Frontier

For one site and one crawl, the pages found and not yet fetched: the librarians' to-do list.

- **It is not** a table. Its size is the `pending` column of `crawl_requests`.
- **Use instead of:** queue, backlog, crawl list.

## Handover

Transfer of a shelf’s catalogue when a new fixed list changes its librarians. Unlike a change of active librarian, this restarts Raft. [Recovery without an old quorum](architecture/crawling.md#replacement-and-handover) can lose recent changes.

- **Use instead of:** reconfiguration, failover, migration, recovery.

## Holder

A peer that stores a copy of a part of a site, including its segments and open file, and builds its own rows folders.

- **It is not** necessarily a librarian or a reliable peer. The required copies are kept on reliable peers, but other willing peers can hold copies too.

## Host

One host name under a site, such as `shop.example.com` under `example.com`. Hosts are found by following links, and listed in the `hosts` table.

- **It is not** a site, and it is not a computer. A peer that holds data is a holder, not a host.
- **Use instead of:** subdomain, hostname.

## Lease

A short-lived permission to fetch a few pages of one site, at a set pace. It says how long it lasts, and the fetching peer counts that from the moment it asked. A peer with capacity to spare asks a site's active librarian for one, and every lease has a row in `leases`.

- **It is not** a standing assignment. A lease not returned in time goes to another peer.
- **Use instead of:** ticket, task, assignment, work order.

## Librarian

A reliable peer responsible for a shelf’s catalogue, crawl rates, leases and placement of copies. Up to three librarians use Raft to coordinate. One is active; the others stand by. It is a role, not a kind of peer or an admin privilege.

- **Use instead of:** bookkeeper, coordinator, leader, tracker, scheduler, master.

## List of reliable peers

A list of reliable peers, scores, offers and open status, identified by restart number, shift number and fingerprint. Peers derive it from the ranking and signed watcher notes. Only a restart list carries an owner’s signature. Roles are calculated from the list, not assigned in it. See [decision 61](decisions/061-watchers-and-the-list.md).

- **Use instead of:** core list, validator set, roster.

## Main network

The network a new installation would ask to join by default under [decision 20](decisions/020-main-network.md).

- **It is not** the only network. Anyone can start another with the same program.
- **Use instead of:** official network, default network, global network, mainnet.

## Media type

The type a server declares for a response, such as `text/html` or `application/json`. It is recorded, and helps decide the format, but never decides what is kept.

- **It is not** the format, which is how the bytes were actually read.
- **Use instead of:** content type, MIME type, declared type, announced type.

## Member

A person in a network, known to it by their member id. A member runs one peer or many.

- **It is not** a peer. The member is the person, and a peer is a copy of the program that they run. A member has no account, name or email.
- **Use instead of:** user, participant, operator, account.

## Member id

The public name of a member, made from their member key. Their crawl requests name it, each of their peers shows it in its membership pass, and an admin's signature on it shows the member was approved.

- **It is not** kept apart from the member's network address. A peer that connects to one of the member's peers sees both.
- **Use instead of:** user id, account, username, member public key.

## Member key

A secret shared by all of a member’s peers in one network. It signs member actions and peer passes. The member id is public. Joining a different network creates a separate member key.

- **Use instead of:** member secret, seed, recovery phrase, master key, password.

## Member list

The set of signed member approvals for a network: every member id an admin has approved, held in shared state and fetched when needed.

- **It is not** the list of reliable peers or the removed list.
- **Use instead of:** directory, roster, membership table.

## Membership pass

What shows that an id belongs to a network. A member's is an admin's signature on their member id. A peer's is a signature on its peer id made with its member's key, together with that admin's signature on the member id. Anyone can check either knowing only the admins' ids.

- **It is not** a password or a secret. It can be shown to anyone.
- **Use instead of:** certificate, token, invite, credential, licence.

## Minimum resources

The least storage, bandwidth, cores and memory a network requires a peer to offer. Setup defaults may be higher. The site minimum concerns demand for a site, not resources.

- **Use instead of:** quota, entry fee, requirement.

## Neighbour

A peer with which another peer regularly exchanges announcements, watcher notes and the shelf map. Not every connection makes two peers neighbours. See [decision 69](decisions/069-a-peer-keeps-a-few-neighbours.md).

- **Use instead of:** gossip peer, mesh peer, bootstrap peer.

## Network

The peers that share one corpus and all the work of keeping it, under the configuration its owners set.

- **It is not** something a peer can be without. A peer on its own is a network of one, and a peer belongs to one network at a time.
- **Use instead of:** cluster, swarm, community, federation.

## Network id

The fingerprint of version 1 of a network's signed network record. Every later version of the network record, every membership pass, every access request and every entry on the removed list names it, so nothing signed for one network can be replayed on another and any peer can verify a fetched record chain back to version 1.

- **It is not** the network's name, which owners can edit, or the local folder name under `<data>/networks/`.
- **Use instead of:** genesis hash, chain id, cluster id.

## Network record

The signed, numbered configuration of a network: name, rules, capabilities, limits, resource minimums and defaults, default site minimum, the number of copies, the settings for the reliable peers, admins and owners. Its owners change the settings.

- **It is not** part of the program. Each network writes its own. It is not the list of reliable peers either, which every peer works out from the ranking it holds and the watchers' notes.
- **Use instead of:** config, manifest, charter, constitution, genesis file.

## Node

One row of the `dom` table: the document itself, an element, a piece of text, a comment or one of four other kinds in a parsed page, with its place in the page's tree.

- **It is not** a computer in the network. That is a peer.

## Normal form

The spelling used to compare page addresses. For example, fragments and default ports are removed. See [decision 30](decisions/030-normal-form.md) for the complete rules.

- **Use instead of:** canonical URL, normalized URL, cleaned URL.

## Note

A signed statement other than a capture: a crawl request, a removal, a change to the network record, a watcher's count of which peers were online. A note goes to the peers that need it and can be fetched from them by members of the network.

- **It is not** either of two short texts that share the word: the text an admin may attach to a removal, always called "the removal's note", or the text a person may send with their access request, always called "the request's note".
- **Use instead of:** message, event, transaction.

## Open file

The file a part's newest captures are written to before they are sealed into a segment. A capture counts as recorded once it is flushed there, and is then queryable in `captures`, and in `pages` if eligible. Its parsed rows become available once the rows builder has built them ([decision 57](decisions/057-rows-beside-segments.md)).

- **It is not** a segment: it grows, whereas a segment is sealed. Removals and part splits can rewrite segments.
- **Use instead of:** log, journal, write-ahead log, buffer.

## Open line

A connection that a peer which is not open keeps to an open peer so others can send it small messages, ask it to call back or arrange simultaneous dial.

- **It is not** a relay for documents or query results; those travel directly between peers.

## Open peer

A peer others can call directly. Peers that are not open can still be reached through [open lines](#open-line). Being open says nothing about time online.

- **Use instead of:** reachable peer, callable peer, public peer, listening node.

## Owner

An admin who can change network settings, revoke admin privileges, grant ownership and restart the list of reliable peers. The creator is the first owner. Owners can step down but cannot be removed.

- **Use instead of:** founder, superadmin, root.

## Page

One address on the web with at least one unflagged capture, whose latest unflagged capture is not a redirect. Its row in `pages` points at that capture, and each crawl that reaches it adds a capture.

- **It is not** a capture, and it is not a site. An address whose every capture is flagged, or whose latest unflagged capture redirects, has captures and no page. A later flagged capture does not replace an earlier unflagged one.
- **Use instead of:** resource, entry, URL record.

## Parser version

One number for all the parsers, raised whenever any row of any document would come out different. It is in the name of each rows folder.

- **It is not** the version of the program, or of the capture record.
- **Use instead of:** schema version, recipe, contract version.

## Part

A continuous range of addresses within one site, kept by the same holders. All captures of a page stay together. A site starts with one part. See [ordering and splitting](architecture/storage.md#spreading-a-site-across-parts).

- **Use instead of:** shard, partition, bucket.

## Pattern

An address with optional `*` wildcards matching any text, including slashes. It limits both the links followed and the addresses captured. A leading `*.` requires a site, not a bare suffix or IP address. See [examples](architecture/crawling.md#patterns-and-receipts).

- **Use instead of:** filter, glob, scope, seed list.

## Peer

One running copy of OWC. It always belongs to exactly one network, which may have no other members, and to one member.

- **It is not** a person. That is a member. It is not a server with special standing either: every peer runs the same program.
- **Use instead of:** node, client, instance, machine, worker.

## Peer id

The public name of a peer, made from its peer key. It is on every capture the peer made, and other peers see it beside the peer's network address and its member id.

- **It is not** a name anyone chose. Whose peer it is shows in its membership pass.
- **Use instead of:** node id, username, peer public key.

## Peer key

The secret each peer makes on its first run and never shares. It signs that peer's captures and the other work it does as a peer.

- **It is not** the member key, which signs what the member does. A peer holds both.
- **Use instead of:** node key, machine key, peer private key.

## Piece folder

An immutable rows folder for up to 64 captures in an open file. The rows builder merges pieces when the file seals. Pieces make parsed rows available before sealing.

- **Use instead of:** partial rows, live rows, delta.

## Posting

One line on a board: a site that has room for more fetching peers, with how many members asked for it, how many more peers it has room for, how many pages are left, and how long it has waited.

- **It is not** a crawl request, which a member makes. It is not a lease either: a peer that picks a posting asks the librarian for one.
- **Use instead of:** offer, advert, vacancy.

## Quorum

A majority of one shelf’s librarians: one of one, both of two or two of three. Changes require a quorum; reads do not. The [watcher threshold](architecture/peers.md#updating-the-list) is a different rule.

- **Use instead of:** majority, consensus.

## Raft

The method by which a shelf's librarians keep their copies of its catalogue the same, and by which one of them at a time is active. The program uses the raft-rs library for it ([decision 68](decisions/068-librarians-agree-by-raft.md)).

- **It is not** what a change to the catalogue means: leases, to-do lists and rates are our own code. It does not guard against a librarian that lies.
- **Use instead of:** replication protocol, Paxos, agreement protocol.

## Ranking

The network’s ordering of peers by their time online. A peer’s score averages its online shares over the last 30 and 7 days, with the periods set by the network record. Every peer derives the next ranking from the previous one and the watchers’ notes. Its top share supplies the list of reliable peers ([decision 43](decisions/043-reliable-peers-ranking.md)).

## Rate limit

The most requests per second sent to one site, by one peer and by the whole network. Each peer counts as its own visitor, even when it shares a network address with other peers (decision 40). Both are ceilings, and the network slows below them when a site shows strain.

- **It is not** a limit on members. Nothing limits how much a member requests or queries yet.
- **Use instead of:** throttle, politeness delay, crawl delay.

## Reach

How other peers can connect to a peer: `open` (others can call it directly), `easy` (not open, behind a router that shows the same outside network address to different peers), `hard` (not open, behind a router that shows a different outside network address to each destination), or `closed` (not open locally, when fewer than two distinct-address observers are available or the NAT kind cannot be classified yet). `unknown` means reach has not yet been established.

- **It is not** whether the peer is online or reliable. A peer can change reach without changing its peer id.
- **Use instead of:** NAT type, reachability class, cone NAT, symmetric NAT.

## Registered domain

The domain immediately below a registry suffix, such as `example.com` for `shop.example.com`, worked out with the public list of domain suffixes. Private entries in that list do not divide OWC sites: `someone.github.io` belongs to `github.io`. See also site for names without a registered domain.

- **Use instead of:** root domain, apex domain, base domain.

## Reliable peer

A peer ranked near the top for time online. Reliable peers hold lasting copies, maintain shared state and serve as watchers and librarians. The [cut-off](architecture/peers.md#reliable-share) depends on the ranking, not an admin’s judgement or whether the peer is open.

- **Use instead of:** server, supernode, full node, core peer, validator.

## Removal

An admin’s signed decision to delete a capture, page or host, optionally stating why. The decision remains public. Lifting it cannot restore deleted content. [Removing a member](architecture/admin.md#removing-a-member) is separate.

- **Use instead of:** flag, report, takedown, deletion, moderation.

## Removed list

The short signed list of member ids that admins have removed from a network.

- **It is not** the blacklist, which holds pages and hosts that admins removed.
- **Use instead of:** ban list, kick list, revocation list.

## Rows builder

The peer’s background task that parses captures into piece folders and rows folders. It runs outside the store lock so recording a capture does not wait for parsing ([decision 57](decisions/057-rows-beside-segments.md)).

## Rows folder

The folder beside a segment that holds the rows its holder built from it, merged from piece folders or parsed from the segment: one Parquet file for each of `documents`, `dom`, `links`, `json` and `csv`, named by the segment and the parser version. Each holder builds its own.

- **It is not** part of the segment. It is never copied or signed, and it can always be built again from the segment.
- **Use instead of:** index, sidecar, derived file.

## Sealing peer

The one holder of a part that numbers incoming captures and passes each on to the other holders at once, a reliable peer where one is willing to hold the site. Every holder writes them to its own open file in that order and seals the same segments, so all copies are identical.

- **It is not** a librarian, and it holds no more of the data than the other holders do.
- **Use instead of:** writer, primary, packer.

## Segment

A sealed batch of captures and their text in one part. Its name fingerprints the ordered capture ids. Holders build rows locally. Only removal or a part split rewrites a sealed segment.

- **Use instead of:** chunk, block, file, batch.

## Sequence number

A capture's place within its part: 1, 2, 3 and so on, with no gaps. It is kept beside the signed record, not inside it.

- **It is not** part of the capture's identity. The capture id does not depend on it.
- **Use instead of:** offset, index, position.

## Shared state

Network records and membership, removals, announcements, rankings, watcher notes, reliable peer lists and the shelf map. The corpus and catalogues are separate. See [which peers keep what](architecture/peers.md#state-held-by-each-peer).

- **Use instead of:** metadata, control plane, ledger, global state.

## Shelf

A range of sites ordered by reversed domain labels. Its librarians share one catalogue. The network starts with one shelf and splits it as load grows. Every peer keeps the shelf map.

- **Use instead of:** shard, bucket, range, group, region.

## Shift

A period with one set of watchers, numbered from 1970. Its length is set at network creation and defaults to six hours. At its end peers derive the next list of reliable peers or retain the current one if too few notes arrive.

- **Use instead of:** term, epoch, round, period.

## Simultaneous dial

A way for two peers that are neither open to connect directly: an open peer holding an open line to one of them tells each the other's outside network address, and both call at once so each router lets the other side in.

- **It is not** a relay: no data passes through the open peer. It is not a call-back either, which works when one side is open.
- **Use instead of:** hole punching, NAT traversal, DCUtR, call at the same moment.

## Site

A registered domain, such as `example.com`, with every host under it. Crawl requests, crawls, rate limits and storage are organised by site. A host that is all suffix, such as `co.uk` or `localhost`, is its own site; an IP address is its own site too. An unknown suffix uses the last label, so `docs.big.test` belongs to `big.test` ([decision 56](decisions/056-hosts-is-worked-out-when-asked.md)).

- **It is not** a host. `shop.example.com` is a host of the site `example.com`. It is not always one publisher's website either: a domain that hosts many people's pages, such as `wordpress.com`, is one site.
- **Use instead of:** domain, website.

## Site minimum

How many distinct members must request a site before a peer fetches and stores it. The default is zero. A member’s own requests always qualify. This threshold is not a list of blocked sites.

- **Use instead of:** whitelist, allowlist, risk level, site filter.

## Start page

The desktop app's page for choosing a computer and network, connecting to a peer or setting one up. It stays available even if the chosen peer cannot be reached.

## Suffix

The registry part of a host name under which domains are registered, such as `com` or `co.uk`. OWC ignores private suffix entries. A host that is all suffix is its own suffix; an IP address has none.

- **Use instead of:** TLD, top-level domain, extension.

## Text check

The rule that decides whether a response is kept: its document must contain none of the binary data bytes defined by the WHATWG MIME Sniffing Standard. This permits tab, line feed and other specific control bytes; it is not a ban on every control character. It checks the whole document, including an empty one, never the media type ([decision 29](decisions/029-text-and-format.md)).

- **It is not** the format, which is decided only for documents that pass.
- **Use instead of:** binary check, text detection.

## Voice

What a peer counts when it checks the list of reliable peers it holds against the lists others hold. The peer itself is one voice, and each member among its neighbours is one more, its own member too: all of that member's peers count once, and where they name different lists, or one of them has not said yet what it holds, that member is one voice that names nothing. A neighbour's member is the one its membership pass names. Neighbours here are the peers it picked and the peers it accepted, and for a peer that is not open, the open peers it keeps a line with. A peer takes another list when more than half of its voices name it, and takes an earlier fixed list it was not there to work out only when more than half of its other voices name it. When it takes a list, it keeps the fixed lists it holds from before that list's shift and gives up those from that shift on, which were worked out from the list it was just told was wrong. A lab where one member runs every machine counts by the same rule, so there all the other machines are one voice.

- **It is not** a vote anyone casts: a peer counts what its neighbours already say whenever they compare what they hold. Nor does a peer that only holds a line on another count as one of its voices.
- **Use instead of:** vote, quorum, peer count.

## Watcher

A reliable peer that checks which peers are online at random times during a shift and signs its observations. Watchers do not vote on the ranking. [Selection and scoring](architecture/peers.md#watchers) follow fixed rules.

- **Use instead of:** recruiter, monitor, validator, witness, prober.

## Work request

A direct message between peers about crawl work, such as asking for a lease. It includes the relevant request, crawl and lease ids as they become available. It receives one answer. A member asks for a crawl with a [crawl request](#crawl-request).

- **Use instead of:** RPC, job request.

## Workspace

The screens for using the peer the desktop app is connected to. The workspace opens only after the peer answers and the app checks its identity. Disconnecting returns the member to the start page.
