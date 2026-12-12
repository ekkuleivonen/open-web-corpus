# Open Web Corpus: Glossary

*One list of terms for the [overview](overview.md), the [architecture](architecture/README.md), the [schema](schema.md) and the [decisions](decisions/README.md). Nothing here is built yet.*

Each term has up to three things under it:

- what it is
- **It is not**: what it gets confused with
- **Use instead of**: other words for the same thing. The heading is the one word we use. If a word you are about to write appears on one of these lines, write the heading instead.

Terms are in alphabetical order.

One rule runs through the names: a **key** is kept secret by whoever made it, and an **id** is shown to others.

## Access request

What a person's first peer sends to a network's admins in order to join: their member id, and an optional short text in their own words, up to 280 characters, saying who they are or why they want to join. That text is called "the request's note", and only admins see it. An admin approves the access request by signing the member id.

- **It is not** a crawl request, which asks for a crawl. It does not say what the person's peers offer either: they announce that themselves once they are in.
- **Use instead of:** application, sign-up, join request.

## Address

What the documents call a URL: where one page is found, such as `https://example.com/docs/intro`. Column names in the tables keep `url`.

- **It is not** a network address, which is the internet address of a computer. It is not a link either: a link is found inside a page and points to an address.
- **Use instead of:** URL, URI, web address.

## Admin

A member who can approve requests to join, remove members, remove content and make other members admins.

- **It is not** an owner, who can also change the network's settings and take the admin role away. An admin does not own the corpus.
- **Use instead of:** moderator, maintainer.

## Announcement

A short statement a peer signs about itself: its peer id and member id, how to reach it, what it offers and how much storage it is using, and a number that goes up so the newest one wins. A peer signs a new one whenever any of it changes. Every peer holds the newest announcement of every peer, and `peers` has one row for each.

- **It is not** a note from a watcher, which says what another peer saw of it. A peer's time online is never in its own announcement.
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

What a site puts between a fetch and its page to keep programs out, such as a "prove you are human" check. OWC never gets past one: the response is captured as it came back, and the flagger flags it `blocked`.

- **Use instead of:** bot wall, challenge page, captcha page, anti-bot.

## Capability

Something a network does when fetching, set in its network record for all members alike: honouring robots.txt, and rendering pages in a browser.

- **It is not** a choice a peer makes. A member does every kind of work its network does, or does not join. Whether a peer has a browser it can use is a fact about the machine, like its memory, and work that needs one goes to peers that have one. Which sites a peer works on is a different thing: its site minimum.
- **Use instead of:** feature, option, mode.

## Capture

One fetch of one page at one moment: the time, how it was requested, what came back and which peer fetched it. It may carry flags saying why it is not the real page.

- **It is not** a page. A page is an address, and it has many captures over time. A failed fetch is a capture too.
- **Use instead of:** snapshot, crawl result, observation, fetch record.

## Catalogue

What a shelf's librarians keep, each in a copy of their own, for every site on the shelf: the crawl requests being served, the to-do list of each crawl, each lease and how it ended, which peers hold which part, and the list of segments in each part. The active librarian writes every change as a numbered entry, and acts on it only once a quorum of them hold it.

- **It is not** the corpus: it holds a site's addresses, never its pages. It is not shared state either: only that shelf's librarians hold it.
- **Use instead of:** books, ledger, index, site state.

## Contribution

The work a member's peers have done for the network: crawling, storing, answering queries, and for reliable peers also keeping catalogues and holding the shared state. Every peer names its member, so it can be added up per member, and may later limit what a member can request.

- **It is not** money.
- **Use instead of:** credit, reputation, score, karma, stake.

## Control socket

The local socket a running peer listens on, inside a private directory in its data folder, so `owc` commands on the same machine can talk to it.

- **It is not** a network port, and no other machine can reach it.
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

A member's note, signed with their member key and naming their member id, asking for one crawl of an address pattern, with an optional limit on pages and an optional starting page. A file of up to 10,000 patterns can be requested at once. It is the one way anything gets crawled, and it is scheduled at once. `owc crawl` makes one.

- **It is not** a query, which is SQL and reads what is already there. It is not a schedule either: crawling again takes a new crawl request. It is not an HTTP request, which a peer sends to a site when it fetches a page.
- **Use instead of:** request, job, crawl job, order, subscription, collection.

## Desktop app

The window a member opens on their own computer to see and use their network: the same things `owc` commands do, shown on screen. It talks to a running peer over its control socket.

- **It is not** a peer, and closing it does not stop one. It is not a web page that others can reach.
- **Use instead of:** GUI, graphical interface, app, frontend, dashboard.

## Deterministic

Giving the same output for the same input, every time, on every machine.

## Dial-back

The call a peer makes back to another peer that asked it to check its reach, to the address the asker named, carrying the nonce the asker gave. It is made under a key made for that one dial-back, from a fresh port, and closes once the nonce is answered.

- **It is not** a call-back, which connects two peers to work together. A dial-back carries nothing but its nonce.
- **Use instead of:** probe connection, dialback, reach probe connection.

## Diary

A peer's own record of what happened to it and how long things took, one line each, with the ids each line concerns. It is a file of a fixed size in the peer's data folder, and the oldest lines go when it is full.

- **It is not** a table, and it is not shared. Only the peer's own member reads it, and no query is written in it. What is true for everyone is in the tables.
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

A short value computed from some bytes, which changes if they change. OWC uses SHA-256. Texts are named by their fingerprints, and segments by the fingerprint of their capture ids.

- **It is not** a way to recognise a browser or a person.
- **Use instead of:** hash, checksum, digest.

## Flag

One reason a capture is not the real page. A capture carries a list of them, empty for the real page, and `pages` never points at a flagged capture. The fetch records what went wrong: `refused`, `network_error`, `document_too_large`, `not_text` or `http_error`. The flagger adds what came back instead of the page: `blocked` for a bot blocker, `login_wall`, `paywall`, and `empty_shell` for a page whose content its scripts would fill in later.

- **It is not** kept for the flagger's flags. They are worked out each time a capture is read, so a better flagger judges old captures again.
- **Use instead of:** error, tag, incomplete. A capture with no flags is unflagged, never complete, successful or valid.

## Flagger

The list of fixed rules that flags a capture that is not the real page. Each rule gives one flag when all of its conditions hold. A rule has one or more conditions, each one of these: the status is one of some codes, a header is present or has a value, or the text contains a phrase. It has a version number, raised whenever any capture's flags could come out different.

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

The one way a shelf's librarians change. When the last fixed list of reliable peers gives a shelf other librarians, the old ones stop, and the new ones take the newest copy of the catalogue and start it again under that list. Once a quorum of the old ones have stopped, nothing is lost. Where the old ones are gone, the catalogue can be set back, and pages are fetched twice.

- **It is not** stepping back, where an active librarian passes its role to another of the same three.
- **Use instead of:** reconfiguration, failover, migration, recovery.

## Host

One host name under a site, such as `shop.example.com` under `example.com`. Hosts are found by following links, and listed in the `hosts` table.

- **It is not** a site, and it is not a computer. A peer that holds data is a holder, not a host.
- **Use instead of:** subdomain, hostname.

## Lease

A short-lived permission to fetch a few pages of one site, at a set pace. It says how long it lasts, and the fetching peer counts that from the moment it asked. A peer with capacity to spare asks a site's active librarian for one, and every lease has a row in `leases`.

- **It is not** a standing assignment. A lease not returned in time goes to another peer.
- **Use instead of:** ticket, task, assignment, work order.

## Librarian

A reliable peer doing a chore for one shelf of sites: keeping its catalogue. That means, for each site on the shelf, keeping its to-do list, handing out crawl work at the site's rate, knowing which peers hold which part, and topping up the parts that have too few copies. Each shelf has three, from three different members where there are that many, one active and the others standing by, and a site's librarians are those of its shelf. Where a network has fewer than three reliable peers, a shelf has the librarians there are: one works alone, and two need each other. They are worked out from the shelf's name and the last fixed list of reliable peers: the first three in the shelf's ranking of reliable peers that are open peers and belong to different members, with others filling the places that are left where there are not enough. A peer that offers more bandwidth comes up more often, and so keeps more catalogues. The active one acts on a change only once a quorum of the shelf's librarians hold it, and with three, two of them can replace it. Only a new fixed list of reliable peers changes which peers a shelf's librarians are, by a handover. They keep their copies in step by Raft.

- **It is not** a third kind of peer, and it is not chosen by anyone. A reliable peer is a librarian for some sites whatever its site minimum, and open peers come first: it holds a site's list of addresses, never its pages. It has no say over content or membership.
- **Use instead of:** bookkeeper, coordinator, leader, tracker, scheduler, master.

## List of reliable peers

The numbered list that names a network's reliable peers, each with its score, what it offers and whether it is open. One is in force for each shift. Nobody writes it and nobody signs it: every peer works it out by one fixed rule from the ranking it holds and the watchers' notes, and the list changes only when notes from at least two-thirds of the shift's watchers are there. A peer that has just joined is handed the last fixed list, with its ranking, by the first peer it reaches, with the fixed lists of the kept shifts before it, and keeps it only until more than half of its voices name another. Every peer works out who holds each role from it, such as a site's librarians. A list is named by its restart number, its shift number and its fingerprint, and it is **fixed** once two-thirds of its own shift's watchers' notes name it: until then a late note can still change it. Every message about a shelf's catalogue names the list it was worked out from. If so many reliable peers are lost at once that the list can no longer change, an owner restarts it by signing a new first list, with a restart number one higher, so that it is newer than every list before it.

- **It is not** the member list, which names everyone an admin approved. It is not part of the network record either, and it names no roles: those are worked out from it.
- **Use instead of:** core list, validator set, roster.

## Main network

The first network, started by this project. A new installation asks to join it by default.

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

The secret a member keeps for one network. Each network a person joins gets its own member key, made when their first peer joins that network, and every one of their peers in that network holds a copy. The member id is made from it. It signs what the member does, and the membership passes of their peers in that network.

- **It is not** shown to anyone. Others see only the member id. It cannot be replaced either: whoever holds it is that member, so keeping their machines safe is the member's own responsibility.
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

The least storage, bandwidth, cores and memory a peer must offer to belong to a network and to query it. Each network also sets defaults, which setup proposes.

- **It is not** checked, at first, against what a peer actually delivers. It says nothing about time online either: no peer has to be online for a set share of the time, and time online only decides which peers are reliable. It is not a budget: it limits what you must give, not what you may ask.
- **Use instead of:** quota, entry fee, requirement.

## Neighbour

One of the few peers a peer keeps a connection to, so that news reaches it: announcements, watchers' notes and the map of shelves are passed from neighbour to neighbour. A peer picks its neighbours at random from the announcements it holds. An open peer swaps one every few minutes. A peer that is not open has the open peers that hold its lines as neighbours, and swaps them rarely.

- **It is not** every peer a peer talks to. A connection to a librarian or to a holder is made for a piece of work and closes when the work is done.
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

One row of the `dom` table: the document itself, an element, a piece of text, a comment or one of four rarer kinds in a parsed page, with its place in the page's tree.

- **It is not** a computer in the network. That is a peer.

## Normal form

The one spelling an address is given before a crawl checks whether it has seen it: host name in lowercase, no default port, no `#fragment`, query settings sorted, tracking settings and session ids removed. The rules are in [crawling](architecture/crawling.md). Two addresses with the same normal form are the same page.

- **It is not** a guess that two pages have the same content. Case in the path, a trailing slash and `www.` are left as written.
- **Use instead of:** canonical URL, normalized URL, cleaned URL.

## Note

A signed statement other than a capture: a crawl request, a removal, a change to the network record, a watcher's count of which peers were online. A note goes straight to the peers that need it and can be fetched from them by anyone.

- **It is not** either of two short texts that share the word: the text an admin may attach to a removal, always called "the removal's note", or the text a person may send with their access request, always called "the request's note".
- **Use instead of:** message, event, transaction.

## Open file

The file a part's newest captures are written to before they are sealed into a segment. A capture counts as recorded once it is flushed there, and can be queried from then on.

- **It is not** a segment: it grows, and a segment never changes.
- **Use instead of:** log, journal, write-ahead log, buffer.

## Open peer

A peer that other peers can call. The program tries to make every peer one without the member doing anything, by asking the home router to open a port. A peer that is not open calls out to a few open peers and keeps those lines open, so that it can still be reached.

- **It is not** a reliable peer. One is about being called, the other about being online, and a peer can be either without the other.
- **Use instead of:** reachable peer, callable peer, public peer, listening node.

## Owner

An admin who can also change the settings in the network record, take the admin role away from an admin, make an admin an owner, and restart the list of reliable peers when so many of them are lost at once that the list can no longer change. Whoever starts a network is its first owner, and a network can have many.

- **It is not** a role anyone can take away. An owner can only step down. An owner does not own the corpus either.
- **Use instead of:** founder, superadmin, root.

## Page

One address on the web with at least one unflagged capture, whose latest unflagged capture is not a redirect. Its row in `pages` points at that capture, and each crawl that reaches it adds a capture.

- **It is not** a capture, and it is not a site. An address whose every capture is flagged, or that now redirects, has captures and no page.
- **Use instead of:** resource, entry, URL record.

## Parser version

One number for all the parsers, raised whenever any row of any document would come out different. It is in the name of each rows folder.

- **It is not** the version of the program, or of the capture record.
- **Use instead of:** schema version, recipe, contract version.

## Part

A contiguous stretch of one site's addresses, in sorted order of reversed ASCII host labels, path, query, scheme and port. Every site starts as one part and splits past 1 GiB of compressed segments when each side keeps at least a quarter of its bytes. Every capture of a page goes to the same part, so a page's history stays together, and a site's parts form an unbroken chain from start to end.

- **It is not** a segment. A part is made of many segments. It is not a component of the program either, which the parts list numbers.
- **Use instead of:** shard, partition, bucket.

## Pattern

An address with optional `*` wildcards, which match anything including slashes. `*.example.com/*` is a whole site, `example.com/docs/*` one path, and an address with no `*` a single page. A pattern beginning with `*.` must name a site, never a bare suffix (such as `*.co.uk/*` or `*.localhost/*`) or an IP address. It decides both what a crawl captures and which links it follows.

- **It is not** a regular expression, and there is no separate way to name a host, a path or a single page.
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

A rows folder for a few captures of an open file, up to 64, written by the rows builder while the open file grows, so that their rows can be queried before it seals. It is finished when it appears and never changes. When the open file seals, its pieces are merged into the segment's rows folder.

- **It is not** kept: it is deleted once the segment's rows folder is complete and no query can still be reading it, and every piece is deleted when the store opens.
- **Use instead of:** partial rows, live rows, delta.

## Posting

One line on a board: a site that has room for more fetching peers, with how many members asked for it, how many more peers it has room for, how many pages are left, and how long it has waited.

- **It is not** a crawl request, which a member makes. It is not a lease either: a peer that picks a posting asks the librarian for one.
- **Use instead of:** offer, advert, vacancy.

## Quorum

More than half of a shelf's librarians: two of three, both of two, the one of one. A shelf's active librarian needs a quorum to hold each change, itself among them, before it hands out work or passes on a removal. With three, two are also what it takes to replace a stuck active librarian. The two sides of a split cannot both have a quorum, so while both sides of a split network hold the same list of reliable peers, it never has two librarians acting for one shelf.

- **It is not** about members. It concerns only a shelf's librarians. Saying which peers hold a site needs no quorum: any one of the shelf's librarians answers. It is not the rule for the list of reliable peers either, which changes only with notes from two-thirds of a shift's watchers.
- **Use instead of:** majority, consensus.

## Raft

The method by which a shelf's librarians keep their copies of its catalogue the same, and by which one of them at a time is active. It is not ours: it was made for exactly this, proved, and is run in many databases. The program uses the raft-rs library for it.

- **It is not** what a change to the catalogue means: leases, to-do lists and rates are our own code. It does not guard against a librarian that lies.
- **Use instead of:** replication protocol, Paxos, agreement protocol.

## Rate limit

The most requests per second sent to one site, by one peer and by the whole network. Each peer counts as its own visitor, even when it shares a network address with other peers (decision 40). Both are ceilings, and the network slows below them when a site shows strain.

- **It is not** a limit on members. Nothing limits how much a member requests or queries yet.
- **Use instead of:** throttle, politeness delay, crawl delay.

## Reach

How other peers can connect to a peer: `open` (others can call it directly), `easy` (not open, behind a router that shows the same outside network address to different peers), `hard` (not open, behind a router that shows a different outside network address to each destination), or `closed` (not open locally, when fewer than two distinct-address observers are available or the NAT kind cannot be classified yet).

- **It is not** whether the peer is online or reliable. A peer can change reach without changing its peer id.
- **Use instead of:** NAT type, reachability class, cone NAT, symmetric NAT.

## Registered domain

The part of a host name that its owner registered, such as `example.com` for `shop.example.com`, worked out with the public list of domain suffixes. It is what a site is.

- **Use instead of:** root domain, apex domain, base domain.

## Reliable peer

A peer in the top share of its network's ranking by time online, counted over the last 30 and the last 7 days. The share is a third to start with. Reliable peers keep catalogues, take their turn as watchers, hold the shared state, and hold the copies that must survive.

- **It is not** a peer that passed a fixed bar: in a network of machines that come and go, the reliable peers are the best of those. It is not a rank that admins hand out either. It is measured by the watchers, and a peer that stops being reliable loses the chores by itself. There are two kinds of peer, reliable and not, and no others. It is not an open peer either: that is about being called, not about being online.
- **Use instead of:** server, supernode, full node, core peer, validator.

## Removal

An admin's signed note that takes a capture, a page or a whole host out of the corpus, with an optional short text saying why. One admin acts alone, and it takes effect at once. The removal stays afterwards as the record of what was removed, and another admin can lift it.

- **It is not** something a member can make or ask for in the program. It is not the removing of a member either, which puts a member id on the removed list. The desktop app lists removals on its "Content removals" screen, named so to tell them apart from removing a member.
- **Use instead of:** flag, report, takedown, deletion, moderation.

## Removed list

The short signed list of member ids that admins have removed from a network.

- **It is not** the blacklist, which holds pages and hosts that admins removed.
- **Use instead of:** ban list, kick list, revocation list.

## Rows folder

The folder beside a segment that holds the rows its holder built from it, merged from piece folders or parsed from the segment: one Parquet file for each of `documents`, `dom`, `links`, `json` and `csv`, named by the segment and the parser version. Each holder builds its own.

- **It is not** part of the segment. It is never copied or signed, and it can always be built again from the segment.
- **Use instead of:** index, sidecar, derived file.

## Sealing peer

The one holder of a part that numbers incoming captures and passes each on to the other holders at once, a reliable peer where one is willing to hold the site. Every holder writes them to its own open file in that order and seals the same segments, so all copies are identical.

- **It is not** a librarian, and it holds no more of the data than the other holders do.
- **Use instead of:** writer, primary, packer.

## Segment

A sealed batch of capture records and their text, within one part of a site, named by the fingerprint of its capture ids in order. A holder that was away, or joins a part later, copies the segments it lacks; the others seal the same segments themselves. Each holder builds the rows from the text itself. Once sealed it never changes, except when a removal takes something out of it, or when its part splits and its segments are rewritten into the two new parts.

- **It is not** a part. A part is a series of segments.
- **Use instead of:** chunk, block, file, batch.

## Sequence number

A capture's place within its part: 1, 2, 3 and so on, with no gaps. It is kept beside the signed record, not inside it.

- **It is not** part of the capture's identity. The capture id does not depend on it.
- **Use instead of:** offset, index, position.

## Shared state

What a network's peers hold in common, apart from the corpus and the catalogues: the network record, the member list, the removals, every peer's announcement, the ranking in force and the watchers' notes with the list of reliable peers and the fixed lists of the last few shifts worked out from them, and the map of shelves. Every peer holds the announcements, the ranking, the notes, the list and the map. The reliable peers hold all of it.

- **It is not** the corpus. Only its small parts are on every peer: what a peer needs to find the others. An ordinary peer fetches the rest when it needs it.
- **Use instead of:** metadata, control plane, ledger, global state.

## Shelf

A stretch of the row of all sites, sorted by site name with its labels turned around. Sites share a shelf: it has three librarians, or as many as there are reliable peers where that is fewer, and one catalogue, which covers every site on it. A network starts with one shelf, and a shelf that is too heavy is cut in two at the halfway mark of its load. Every peer holds the map of shelves.

- **It is not** a part, which is a stretch of one site's pages and is held by the peers that store them. A shelf holds no pages: its catalogue holds each site's to-do lists and where its parts are.
- **Use instead of:** shard, bucket, range, group, region.

## Shift

A numbered stretch of time, 6 hours to start with. Its number is the time since 1970 divided by how long a shift lasts, which is set when a network is created. Each shift has its own watchers, and at its end they publish their notes. From the ranking it holds and those notes, every peer works out the list of reliable peers for the next one. One list is in force for a shift, and it stays for the next when too few notes come.

- **It is not** a lease, which is a short turn of one peer's work on one site.
- **Use instead of:** term, epoch, round, period.

## Simultaneous dial

A way for two peers that are neither open to connect directly: an open peer holding an open line to one of them tells each the other's outside network address, and both call at once so each router lets the other side in.

- **It is not** a relay: no data passes through the open peer. It is not a call-back either, which works when one side is open.
- **Use instead of:** hole punching, NAT traversal, DCUtR, call at the same moment.

## Site

A registered domain, such as `example.com`, with every host under it. Crawl requests, crawls, rate limits and storage are organised by site.

- **It is not** a host. `shop.example.com` is a host of the site `example.com`. It is not always one publisher's website either: a domain that hosts many people's pages, such as `wordpress.com`, is one site.
- **Use instead of:** domain, website.

## Site minimum

The number that says which sites a peer fetches and keeps: how many members must have asked for a crawl of a site. 0 means no minimum, and it is 0 by default, which is every site. A member sets it for each of their peers.

- **It is not** a list of sites, and nobody else sets it. It does not stop a crawl either: a member's own peers always take the member's own crawl requests. It is not the minimum resources, which say what a peer must offer.
- **Use instead of:** whitelist, allowlist, risk level, site filter.

## Suffix

The part of a host name that anyone can register under, such as `com` or `co.uk`.

- **Use instead of:** TLD, top-level domain, extension.

## Text check

The rule that decides whether a response is kept: its document must have no control bytes. It looks at the bytes, never at the media type.

- **It is not** the format, which is decided only for documents that pass.
- **Use instead of:** binary check, text detection.

## Voice

What a peer counts when it checks the list of reliable peers it holds against the lists others hold. The peer itself is one voice, and each member among its neighbours is one more, its own member too: all of that member's peers count once, and where they name different lists, or one of them has not said yet what it holds, that member is one voice that names nothing. A neighbour's member is the one its membership pass names. Neighbours here are the peers it picked and the peers it accepted, and for a peer that is not open, the open peers it keeps a line with. A peer takes another list when more than half of its voices name it, and takes an earlier fixed list it was not there to work out only when more than half of its other voices name it. When it takes a list, it keeps the fixed lists it holds from before that list's shift and gives up those from that shift on, which were worked out from the list it was just told was wrong. A lab where one member runs every machine counts by the same rule, so there all the other machines are one voice.

- **It is not** a vote anyone casts: a peer counts what its neighbours already say whenever they compare what they hold. Nor does a peer that only holds a line on another count as one of its voices.
- **Use instead of:** vote, quorum, peer count.

## Watcher

A reliable peer doing a chore for one shift: asking every peer whether it is there, at random moments, and signing a note of what it saw. A shift has up to seven, no more than two from one member where there are enough members, worked out from the shift's number and the list of reliable peers. At the end of the shift each watcher publishes its note. Every peer works out the next list from the ranking it holds and the notes, once notes from at least two-thirds of the shift's watchers are there.

- **It is not** someone who chooses. A fixed rule turns the ranking before and the notes into the list, and anyone who holds both can work it out again. It does not sign or vote on the list either. And it is not an admin's role: admins have no part in it.
- **Use instead of:** recruiter, monitor, validator, witness, prober.

## Work request

What one peer asks another about crawl work, such as asking for a lease or watching a board. It names the work it is about: its crawl request, its crawl and its lease, each once it exists. It goes straight between the two peers, and gets one answer, which is not itself a work request.

- **It is not** a crawl request, which is a member's signed note asking for a crawl, nor a note, which is signed and passed on to the peers that need it. It is not a query either.
- **Use instead of:** RPC, job request.
