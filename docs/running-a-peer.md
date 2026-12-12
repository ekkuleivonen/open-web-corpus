# Running a peer

Running a peer means offering your computer, connection and disk to a network whose rules you accept. This guide explains the choices and consequences before you join.

## What works today

OWC can crawl and query on one machine. Membership, direct connections and shared-state exchange are built, but peers do not yet share crawling, corpus storage or query execution as the design describes. The rest of this guide describes that intended participation model, with current limits marked where they affect a choice. See [getting started](getting-started.md) for working instructions and the [overview](overview.md) for the wider design.

## Choose a network and its rules

Each network has its own corpus and owners. Owners set its rules, resource minimums, rate limits and whether to honour `robots.txt`. Admins approve each member, remove members and content, and appoint other admins. Only owners can change the settings or take an admin's role away. These are powers of people in that network; the project does not prescribe one policy for all networks. Read the network's rules and settings and ask its owners about anything unclear before joining. The [admin reference](architecture/admin.md) explains their powers and limits.

The software collects text from public pages without logging in or paying. That scope does not itself give permission to crawl a site. A site owner's request to stop does not automatically halt crawling; complaints need to reach the network's admins outside the program.

**Today, the software records the owners' `robots.txt` choice but the crawler does not check `robots.txt`.** Selecting honouring does not yet provide enforcement. See [decision 2](decisions/002-scope.md).

## What your computer contributes

In the design, every member offers storage, bandwidth and computing, and every peer fetches. There is no membership that lets you query while declining fetching or storage work. Approved members whose peers meet the minimum can query the whole corpus. Laptops that sleep and servers that stay online both participate; reliable peers take the chores that need staying power.

You state what each peer offers. The program allocates work rather than asking you about each task. The peer saves your offer and uses the memory setting to limit local queries. Builds from `main` also announce offers to other peers. The settings do not yet allocate shared work or enforce every resource limit. See [peers](architecture/peers.md) for the design.

Your choice of sites is a **site minimum**: how many distinct members must have requested a crawl of a site before your peer fetches and keeps it. A [site](glossary.md#site) normally includes a registered domain and all its hosts. The default minimum is 0, meaning every site. Raising it reduces which sites use your connection and disk; it is not a list of permitted content, and members acting together can meet it.

Your own peers always fetch and keep your own crawl requests, regardless of their minimum. A minimum does not exclude catalogues, which contain addresses rather than page content. Today the setting is recorded, but shared assignment by site minimum is not built. [Decision 41](decisions/041-site-minimums.md) gives the rules.

## Your connection and identity are visible

Peers exchange data directly. A peer you connect to sees your peer id, member id and IP address together. Announcements tell peers how to reach each other. Separate member keys keep your ids distinct across networks, but peers on the same connection can still share an IP address.

The program tries to make your peer callable, including asking your router to open a port. Where that fails, it keeps outgoing lines to open peers so they can arrange direct connections. This exposes a network service on your connection where possible; it provides no anonymity. See [direct connections](decisions/038-direct-connections.md).

Sites your peer fetches see your connection's address. Blocks and human checks can affect ordinary browsing by everyone sharing it. Complaints may reach your connection provider. Consider what running it means for a home, workplace or university connection and the people sharing it.

Per-peer rate limits and slowdown when a site shows strain reduce load; bot blockers are not bypassed. They do not prevent blocks or complaints. Peers sharing one public address currently count separately, and different networks do not coordinate their load. Sharing one allowance per address is a possible later remedy. The proposed slowdown across all sites when an address is in trouble has no settled detection rules. See [protecting the connection](decisions/040-protecting-the-connection.md).

## Keep control of your keys

Your member key represents you in one network; each peer has its own peer key too. In the design every one of your peers holds the member key, so losing control of one machine exposes that identity. This includes a rented server's operator. Linking another peer with a one-time code is designed but not built today.

Keep the member key safe. There is no account reset that recreates a lost secret. For a compromised ordinary member key, the designed response is to ask an admin to remove the old member id and approve a new one. An owner must first take away a compromised admin's role. Nobody can remove an owner, including one whose key was stolen. An owner can only step down voluntarily, with another owner remaining. See [member keys](decisions/037-member-key.md) and [accepted key risks](architecture/peers.md#limitations-and-possible-remedies).

## Shared data and sensitive questions

The designed corpus is shared with every member. Your peer may keep pages another member requested, and your own captures become available to everyone in the network. A site minimum changes assignment, not access permissions. A page disappearing from the web does not remove its captures.

Queries are not published in a table, but the librarians and holders answering a distributed query see the part they answer, your member id and your peer's address. They are therefore not confidential from those participants. Consider this before putting sensitive information in a query. Today queries run locally. See [who sees a query](architecture/queries.md#how-a-network-query-runs).

## Stopping, leaving and losing data

Today `owc peer stop` stops your peer while keeping membership and local data. Graceful departure with `owc peer leave` is not built. In the design it arranges another willing holder for your data before stopping, and warns when you hold the only copy. Network data remains in its local folder. Leaving does not withdraw captures or crawl requests already shared with others.

The network aims to keep several copies, but a site may have only one willing holder. That holder leaving or losing its disk can lose the only copy available to the network. Copies reduce this risk; they do not guarantee preservation. See [copies](decisions/042-copies.md) and the [departure design](architecture/cli.md).

Only admins remove corpus content, each acting alone. Members cannot flag or vote in the program; contact an admin outside it. Removal deletes the content while leaving a public record of what was removed and by whom. Removing a page or host prevents fetching it again until an admin lifts the removal. Lifting restores no old content. A network cannot force someone who left, or exported data, to delete their copy. Content removal is part of the network design, not a working removal service today. See [removal](architecture/removal.md).

## What trust still requires

Signed identities establish who made a statement, not whether a page was really fetched or a query answer is true. Member approval limits admission, but the design accepts dishonest captures, false answers and excessive requests until observed misuse justifies more machinery. Duplicate checks and contribution-based budgets are possible remedies, not current protections. The architecture names these [crawling](architecture/crawling.md#weaknesses-accepted-on-purpose) and [query](architecture/queries.md#deferred-work-and-accepted-weaknesses) weaknesses.

An admin can remove content you wanted, and an owner can change rules you accepted. Public records make those acts visible; they do not reverse their consequences. If the network no longer suits you, you can leave or start another with people you trust.
