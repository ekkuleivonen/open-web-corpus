# Glossary

**Peer** — One running copy of Open Web Corpus.

**Contribution** — The work a peer is willing to do for its network and the resources it makes available for that work. OWC recommends a contribution based on the computer’s hardware. The amounts are estimates, not reservations.

**Contributor** — A peer whose owner has picked a site for its contribution to go to. The ranking for a site would run over its contributors. Not built yet.

**IP country** — A country estimated from the peer’s public direct IP addresses, when they agree. It need not be where a person lives or where a capture was made.

**OWC usage** — CPU time and resident memory of the peer process over a measured period, and the bytes OWC has stored. CPU and memory exclude separate parser processes. **Additional storage** is how much more storage the peer contributes.

**Peer report** — A peer’s signed account of itself in one network, posted on the board. It says how much storage the peer offers, its fleet, IP country and software version, with figures on how it has been running. A peer posts only its own report. The higher signed counter identifies the newer report from that peer, even if the clock moves back. It is not a promise that the peer is ready for work.

**Board** — The latest peer report from every known peer in one network. Each peer keeps a copy, and connected peers bring their copies into line. A report stays up for a set time after it was posted. Unless the peer renews it, it is then off the board. Different peers can see different boards while reports spread. Each peer keeps up to 1,024 reports in memory, for three days by default.

**Ranking** — An ordering of the peers on the board for one job, such as keeping a site’s captures or fetching a site. Every peer computes it the same way, so peers with the same board get the same ranking without asking each other.

**Piece** — A fixed part of one site’s captures that is kept, copied and compared as a whole. A small site is one piece. A bigger site is cut into 2, 4, 8 or more pieces by a hash of the address, so any peer can work out a capture’s piece and one address’s captures stay together. This build writes separate archive files by site. Cutting a site into pieces is not built yet.

**Holder** — A peer that the ranking names to keep a piece. A holder keeps the piece’s captures, builds its tables and answers questions about it. The piece is a whole site.

**Feed** — One stream between two holders for all the sites they share. It carries changes to open files, seals and confirmations. A site stays on the feed while a file is open or a want is unfinished.

**Frontier** — The addresses the network still means to fetch. It covers the whole network and is kept site by site, each site’s part by that site’s dispatcher. It is working memory, not a record. If the dispatcher stops, the next holder rebuilds the queue from unfinished wants, captures and indexed links.

**Want** — A named request to the frontier. The dispatcher saves its name, pattern, starting address, page limit and start time in the site’s file before lending the first address. Any peer can register one or look it up by the printed `site/name`. Choosing how deep to follow links or how fresh the pages must be is not built yet.

**End note** — A record in the site’s file saying when a want finished or reached its limit. If two groups wrote notes for the same want, the later one counts.

**Dispatcher** — The peer the ranking names to keep one site’s part of the frontier. It hands out addresses at the site’s pace and writes the captures for the site’s holders. This is the first holder in ranking order that takes the work.

**Page freshness target** — A network setting for how old the newest capture of an address may get before the network fetches it again. A capture that ended in a timeout or a server error does not count as the newest. An address that no page links to any more and that keeps answering "not found" waits longer. Not built yet.

**Fleet** — One or more peers you manage within a single network. You have a separate fleet in each network. Every peer belongs to one fleet and shares its fleet secret.

**Connected peer** — The peer the desktop uses for SQL and new crawls. Selecting a peer in **My fleet** does not change this connection. **This computer** means the computer running the desktop.

**Peer name and icon** — Private labels saved on the peer they describe. Your fleet can read them. They are not a peer ID, network name or SSH alias.

**Capacity** — Total logical CPU cores, memory or space on the filesystem holding the peer’s data. **Available** is an estimate of how much is free now. A **saved limit** caps the contribution even when more is available.

**Fleet secret** — The private key shared by your fleet. Keep a copy somewhere safe so you can recover the same fleet. Its public key is the **fleet ID**.

**Invitation** — A signed message that lets a new peer join a network. It includes the network settings and one inviting peer’s contact details. It can be checked offline. Signing doesn’t hide its contents.

**Network invitation** — A reusable invitation to join a network with your own fleet. It doesn’t contain the sender’s fleet secret. Anyone with a copy can join and invite others.

**Fleet invitation** — A private invitation to add another peer to your existing fleet and network. It contains the fleet secret. Never publish it.

**Network** — One or more peers that can work together. Sharing a network doesn’t give you control over other members’ peers.

**Network ID** — The public identifier of one network. It doesn’t grant access to the network.

**Peer ID** — The public key of one peer. Each new peer gets a separate private key, the **peer key**.

**Fleet binding** — A fleet signature linking a network ID and peer ID to the fleet ID. The peer also signs this binding. Other peers can check the **signed fleet binding** even when the peer is offline.

**Admission** — Both peers checking network membership and signed fleet bindings before allowing a new Iroh Gossip connection. An **approval** is short-lived permission for one such connection to or from one peer ID in this network.

**Known peer** — A peer whose signed fleet binding has been checked, not necessarily a current neighbour.

**Removal** — A signed decision by a fleet to stop accepting one of its peer IDs in the network. It doesn’t change which fleet made past captures or invalidate the fleet secret.

**Fleet update** — A signed fleet binding, together with the removal if the fleet has removed that peer ID.

**Site** — A group of hosts under the same registered domain, ignoring private suffix entries. An IP address or a host consisting entirely of a registry suffix is its own site.

**Page** — A normalised URL with an unflagged capture, unless its latest unflagged capture redirects. The `pages` table points to the selected capture. The history of the URL includes other attempts too.

**Explore** — The desktop view for following one site, page and capture down to its elements. Its four **layers** are Sites, Pages, Captures and Elements. A **branch** groups pages under a host or a shared URL path, or elements under a parent. A **portion** is the group of rows shown at one time in a long list or branch.

**Linked site** — A site with indexed pages that the centre site links to. The **centre site** is the result of the site search. Sites in this graph are not peers.

**Element** — In Explore, a DOM node, a JSON value or a cell in a CSV or TSV row, as indexed for one capture.

**Capture** — The record of one attempt to fetch a URL, including a redirect, a failure or an attempt with no response. The site’s dispatcher supplies the clock, even when another peer fetches. Copies share the same **capture ID**. Fetching the same URL again creates a new capture. The `captures` table contains indexed captures.

**Capture fingerprint** — An order-independent summary of capture IDs. A holder checks its tables against its own archive using the count, fingerprint and sketch cells. The same count alone would not catch a different set of captures.

**Difference sketch** — A fixed set of cells summarising capture IDs. A holder keeps these cells with the fingerprint as part of its local evidence check.

**Fetcher** — The peer that made the capture. The capture is attributed to its fleet, even if another peer started the crawl or holds the saved page.

For example, you manage the peers on your laptop and home server. Alice manages the peer on her desktop. If all three peers join the same network, your fleet still consists of just the two you manage.
