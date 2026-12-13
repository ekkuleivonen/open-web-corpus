# Open Web Corpus: Glossary

These terms describe the design. See the [README](../README.md) for current features. Use each heading for the corresponding OWC concept. Alternative names below do not restrict unrelated uses, code or quoted output. In OWC names, a **key** is secret and an **id** is public. For Iroh terms use its [endpoints](https://docs.iroh.computer/concepts/endpoints), [address lookup](https://docs.iroh.computer/concepts/address-lookup), [relays](https://docs.iroh.computer/concepts/relays) and [protocols](https://docs.iroh.computer/concepts/protocols). The network design below is planned, not part of the installed program.

## Address

The URL of a page, such as `https://example.com/docs/intro`. SQL uses `url`. A link points to an address. A network address is a way to reach a computer, not its identity.

- **Use instead of:** URL, URI, web address.

## Admin

A member who can approve requests to join, remove members, remove content and make other members admins.

- **It is not** an owner, who can also change the network's settings and take the admin role away. An admin does not own the corpus.
- **Use instead of:** moderator, maintainer.

## Application

A request to join a network as a member. An invitation gives the applicant a starting point, not approval.

## Bot blocker

A challenge intended to keep programs out. OWC records the response rather than bypassing it. Recognised challenges get the `blocked` flag.

- **Use instead of:** bot wall, challenge page, captcha page, anti-bot.

## Capture

One fetch of one page at one moment: the time, how it was requested, what came back and which peer fetched it. It may carry flags saying why it is not the real page.

- **It is not** a page. A page is an address, and it has many captures over time. A failed fetch is a capture too.
- **Use instead of:** snapshot, crawl result, observation, fetch record.

## Capture id

The SHA-256 fingerprint of a capture record’s deterministic CBOR encoding. The record names its document’s fingerprint, while the peer’s signature is kept beside the record. Moving a capture to another part or changing its sequence number does not change its id ([decision 34](decisions/034-signed-captures.md)).

## Connection

The desktop app’s choice of computer, data folder and peer folder, checked against a saved peer id. Use **Iroh connection** for the authenticated link between two endpoints.

## Contact

A peer id and hints about how to reach it, represented by Iroh’s `EndpointAddr`. The hints can go stale without changing the id.

## Control socket

The local socket a running peer listens on, inside a private directory in its data folder, so `owc` commands on the same machine can talk to it.

- **It is not** a network port, and is not exposed directly to other computers. The desktop app can forward it over SSH.
- **Use instead of:** IPC socket, admin socket, daemon socket, RPC socket.

## Corpus

The collection of captures in one network, including those temporarily out of reach. A copy does not add a capture. Only observing the web does.

- **It is not** the whole web, and it is not one member's data. Nobody has a private share of it.
- **Use instead of:** dataset, index, archive, database.

## Corpus snapshot

The exact set of captures and available rows a query reads, after removals. Every table and every retry must see the same set. On one peer this is a local store snapshot. Across peers it requires a complete [inventory](#inventory) for the query's scope.

## Crawl

The work of serving one or more crawl requests for a site: it starts from a page, follows links that match the pattern, and captures each page it reaches once. A page crawled three times was part of three crawls.

- **It is not** on a timer, and it does not repeat. Crawls of many sites run at the same time.
- **Use instead of:** round, run, pass, cycle, sweep.

## Crawl request

A member’s request for one crawl of an address pattern, optionally with a page limit and starting address. See [requests and crawls](architecture/crawling.md#requests-and-crawls).

- **Use instead of:** request, job, crawl job, order, subscription, collection.

## Data folder

The local folder where OWC keeps network folders and the selected network. On Linux and macOS it defaults to `~/.local/share/owc`, using `HOME`; an explicit `--data` selects another folder for a command. The desktop app uses the default ([decision 74](decisions/074-one-data-folder.md)).

## Desktop app

The window for controlling a single peer locally or over SSH. Its **start page** chooses and checks a connection. Its **workspace** shows the connected peer’s queries, crawls, status and diary.

- **It is not** a peer, and closing it does not stop one. It is not a web page that others can reach.
- **Use instead of:** GUI, graphical interface, app, frontend, dashboard.

## Deterministic

Giving the same output for the same input, every time, on every machine.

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

## Founding statement

The proposed signed starting point for a network’s membership history. It names the first owner. It is not needed to check a capture signature.

## Holder

A peer that keeps a copy of captures of a site, and builds its own rows from them. One peer on its own is the only holder of what it fetched.

## Host

One host name under a site, such as `shop.example.com` under `example.com`. Hosts are found by following links, and listed in the `hosts` table.

- **It is not** a site, and it is not a computer. A peer that holds data is a holder, not a host.
- **Use instead of:** subdomain, hostname.

## Inventory

The account of which captures belong to the corpus at a given revision. Track who holds copies separately. Losing contact with a holder changes what can be read, not what must be counted. See [keeping copies](architecture/storage.md#keeping-copies).

## Invitation

A way to ask to join a particular network. It identifies the network and gives one or more contacts. An Iroh [endpoint ticket](https://docs.iroh.computer/concepts/tickets) can describe a contact. Neither grants membership.

## Main network

The network a new installation would ask to join by default under [decision 20](decisions/020-main-network.md).

- **It is not** the only network. Anyone can start another with the same program.
- **Use instead of:** official network, default network, global network, mainnet.

## Media type

The type a server declares for a response, such as `text/html` or `application/json`. It is recorded, and helps decide the format, but never decides what is kept.

- **It is not** the format, which is how the bytes were actually read.
- **Use instead of:** content type, MIME type, declared type, announced type.

## Member

A person in a network. A member runs one peer or many.

- **It is not** a peer. The member is the person, and a peer is a copy of the program that they run. A member has no account, name or email.
- **Use instead of:** user, participant, operator, account.

## Member id

The public identity an admin approves. It stays the same when the member adds or replaces a peer. In the proposed design it is the public half of the member key.

## Member key

The proposed secret a member uses to sign peer grants and decisions in their own name. A peer needs its own peer key, not a copy of this one, to do its daily work.

## Minimum resources

The least storage, bandwidth, cores and memory a network requires a peer to offer. Setup defaults may be higher. The site minimum concerns demand for a site, not resources.

- **Use instead of:** quota, entry fee, requirement.

## Network

The peers that share one corpus and the work of collecting, keeping and querying it. The [membership rules](architecture/admin.md) govern sharing between people.

- **It is not** something a peer can be without. A peer on its own is a network of one, and a peer belongs to one network at a time.
- **Use instead of:** cluster, swarm, community, federation.

## Network id

The public identity of a network, independent of any one peer and of the local folder name. Two networks can have the same name.

## Network record

The proposed shared history of membership, peer grants, roles, shared settings, removals and lifts. It does not set a computer’s resource limits, track current capacity or enumerate captures.

## Node

One row of the `dom` table: the document itself, an element, a piece of text, a comment or one of four other kinds in a parsed page, with its place in the page's tree.

- **It is not** a computer in the network. That is a peer.

## Normal form

The spelling used to compare page addresses. For example, fragments and default ports are removed. See [decision 30](decisions/030-normal-form.md) for the complete rules.

- **Use instead of:** canonical URL, normalized URL, cleaned URL.

## Offer

What a member makes available on a peer, such as disk space or bandwidth. An offer does not say how much is free now or commit it to a particular operation.

## Open file

The file a part's newest captures are written to before they are sealed into a segment. A capture counts as recorded once it is flushed there, and is then queryable in `captures`, and in `pages` if eligible. Its parsed rows become available once the rows builder has built them ([decision 57](decisions/057-rows-beside-segments.md)).

- **It is not** a segment: it grows, whereas a segment is sealed.
- **Use instead of:** log, journal, write-ahead log, buffer.

## Owner

An admin who can change network settings, revoke admin privileges and grant ownership. The creator is the first owner. Owners can step down but cannot be removed.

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

The captures of a site, filed together with their own sequence numbers. All captures of a page stay together. Today a site has one part.

- **Use instead of:** shard, partition, bucket.

## Pattern

An address with optional `*` wildcards matching any text, including slashes. It limits both the links followed and the addresses captured. A leading `*.` requires a site, not a bare suffix or IP address. See [examples](architecture/crawling.md#patterns).

- **Use instead of:** filter, glob, scope, seed list.

## Peer

One running copy of OWC. It always belongs to exactly one network, which may have no other members, and to one member.

- **It is not** a person. That is a member. It is not a server with special standing either: every peer runs the same program.
- **Use instead of:** node, client, instance, machine, worker.

## Peer factsheet

A planned view of the evidence about one peer, available to the other peers even when it is away. It distinguishes what the member or peer says from what others have measured. See [what the network knows about each peer](network/requirements.md#what-the-network-knows-about-each-peer).

## Peer grant

The proposed signed permission for one peer id to act for one member id in one network. The [network record](#network-record) tells whether it still applies.

## Peer id

The public half of a peer key. It is on every capture the peer made. In the network design these same bytes are Iroh’s `EndpointId`.

- **It is not** a name anyone chose.
- **Use instead of:** node id, username, peer public key.

## Peer key

The secret each peer makes when it is created and never shares. It signs that peer’s captures. In the network design it also authenticates the endpoint.

- **Use instead of:** node key, machine key, peer private key.

## Peer observation

What one peer learnt by trying to exchange a message with another, including who tried, when, the outcome and any path and timing evidence. Passing it on does not make a second observation.

## Piece folder

An immutable rows folder for up to 64 captures in an open file. The rows builder merges pieces when the file seals. Pieces make parsed rows available before sealing.

- **Use instead of:** partial rows, live rows, delta.

## Rate limit

The most requests per second sent to one site, by one peer and by the whole network. Each peer counts as its own visitor, even when it shares a network address with other peers (decision 40). Both are ceilings, and a peer slows below them when a site shows strain.

- **It is not** a limit on members. Nothing limits how much a member requests or queries yet.
- **Use instead of:** throttle, politeness delay, crawl delay.

## Registered domain

The domain immediately below a registry suffix, such as `example.com` for `shop.example.com`, worked out with the public list of domain suffixes. Private entries in that list do not divide OWC sites: `someone.github.io` belongs to `github.io`. See also site for names without a registered domain.

- **Use instead of:** root domain, apex domain, base domain.

## Removal

An admin’s signed decision to delete a capture, page or host, optionally stating why. The decision remains public. Lifting it cannot restore deleted content.

- **Use instead of:** flag, report, takedown, deletion, moderation.

## Reservation

A peer’s local commitment of resources to a particular operation. Reserving space for a copy is not confirmation that the peer holds it.

## Rows builder

The peer’s background task that parses captures into piece folders and rows folders. It runs outside the store lock so recording a capture does not wait for parsing ([decision 57](decisions/057-rows-beside-segments.md)).

## Rows folder

The folder beside a segment that holds the rows the peer built from it, merged from piece folders or parsed from the segment: one Parquet file for each of `documents`, `dom`, `links`, `json` and `csv`, named by the segment and the parser version.

- **It is not** part of the segment. It is never copied or signed, and it can always be built again from the segment.
- **Use instead of:** index, sidecar, derived file.

## Segment

A sealed batch of captures and their text in one part. Its name fingerprints the ordered capture ids. Only a removal rewrites a sealed segment.

- **Use instead of:** chunk, block, file, batch.

## Sequence number

A capture's place within its part: 1, 2, 3 and so on, with no gaps. It is kept beside the signed record, not inside it.

- **It is not** part of the capture's identity. The capture id does not depend on it.
- **Use instead of:** offset, index, position.

## Site

A registered domain, such as `example.com`, with every host under it. Crawl requests, crawls, rate limits and storage are organised by site. A host that is all suffix, such as `co.uk` or `localhost`, is its own site; an IP address is its own site too. An unknown suffix uses the last label, so `docs.big.test` belongs to `big.test` ([decision 56](decisions/056-hosts-is-worked-out-when-asked.md)).

- **It is not** a host. `shop.example.com` is a host of the site `example.com`. It is not always one publisher's website either: a domain that hosts many people's pages, such as `wordpress.com`, is one site.
- **Use instead of:** domain, website.

## Site minimum

How many distinct members must request a site before a peer fetches and stores it. The default is zero. A member’s own requests always qualify. This threshold is not a list of blocked sites.

- **Use instead of:** whitelist, allowlist, risk level, site filter.

## Suffix

The registry part of a host name under which domains are registered, such as `com` or `co.uk`. OWC ignores private suffix entries. A host that is all suffix is its own suffix; an IP address has none.

- **Use instead of:** TLD, top-level domain, extension.

## Text check

The rule that decides whether a response is kept: its document must contain none of the binary data bytes defined by the WHATWG MIME Sniffing Standard. This permits tab, line feed and other specific control bytes; it is not a ban on every control character. It checks the whole document, including an empty one, never the media type ([decision 29](decisions/029-text-and-format.md)).

- **It is not** the format, which is decided only for documents that pass.
- **Use instead of:** binary check, text detection.

