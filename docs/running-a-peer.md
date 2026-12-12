# Running a peer

A peer runs on your computer and uses your internet connection. Today you can [crawl and query locally](getting-started.md), create a network, approve members and connect peers. Sharing crawls, storage and queries is still under development. This guide explains what joining will involve.

## Choose a network and its rules

Ask the owners about the network’s rules, rates and minimum contributions. [Admins](architecture/admin.md) approve members and decide what content to remove. Owners can change the rules after you join. If the rules no longer suit you, you can leave or start your own network.

The owners choose whether to honour `robots.txt`. **The current crawler records the choice but does not check `robots.txt`.** Check site rules yourself. OWC fetches public text without logging in or paying. A site owner’s request does not itself stop the crawler.

## What your computer contributes

Every peer will fetch pages and contribute storage, bandwidth and computing. There is no query-only membership. A laptop can participate even if it sleeps. [Reliable peers](glossary.md#reliable-peer) take work that needs continuous availability.

You set an offer for each peer. The memory setting limits local queries. Builds from `main` also announce offers, but not every resource limit is enforced yet.

The [site minimum](decisions/041-site-minimums.md) sets how many distinct members must request a site before your peer fetches or stores its pages. Zero allows every site. Your own requests always qualify. This threshold cannot exclude specific content, prevent coordinated requests or restrict catalogues of addresses. It is recorded today for future shared work.

## Your connection and identity are visible

Peers exchange data directly. A peer you connect to sees your peer id, member id and IP address together. Announcements tell peers how to reach each other. Separate member keys keep your ids distinct across networks, but peers on the same connection can still share an IP address.

The program tries to make your peer callable, including asking your router to open a port. Where that fails, it keeps outgoing lines to open peers so they can arrange direct connections. This exposes a network service on your connection where possible; it provides no anonymity. If someone floods an open peer with traffic, everyone sharing its connection can lose internet access.

Start with `owc peer start --no-port-map` to stop OWC asking your router to open a port. This does not keep the peer closed: others may still reach it directly, for example over public IPv6. See [direct connections](decisions/038-direct-connections.md).

Sites your peer fetches see your connection's address. Blocks and human checks can affect ordinary browsing by everyone sharing it. Complaints may reach your connection provider. Consider what running it means for a home, workplace or university connection and the people sharing it.

Rate limits reduce load on each site, not your exposure to complaints. Peers sharing an address count separately. Different networks do not coordinate. [Connection-wide slowdown](decisions/040-protecting-the-connection.md) and shared allowances per address are not protections to rely on.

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

A signature identifies who made a claim. It does not prove a fetch happened or a count is accurate. Approval restricts admission but cannot prevent dishonest answers or excessive requests. Comparing answers from multiple holders and tying budgets to contributions are [possible remedies](architecture/queries.md#deferred-work-and-accepted-weaknesses), not current safeguards.
