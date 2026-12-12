# Running a peer

A peer runs on your computer and uses your internet connection. Today a peer [crawls and queries on its own](getting-started.md). Networks in which peers share crawling, storage and queries do not work yet; they are being designed again from the [network requirements](network/requirements.md). This guide explains what running a peer involves now.

## Your connection is visible to the sites you crawl

Sites your peer fetches see your connection's address. Blocks and "prove you are human" checks can affect ordinary browsing by everyone sharing it. Complaints may reach your connection provider. Consider what running a peer means for a home, workplace or university connection and the people sharing it.

Rate limits reduce load on each site, not your exposure to complaints. Several peers on one machine or one connection each count as their own visitor and do not coordinate. The [connection-wide slowdown](decisions/040-protecting-the-connection.md) is not a protection to rely on yet.

OWC fetches public text without logging in or paying. **The crawler does not check `robots.txt`.** Check a site's rules yourself before crawling it.

## Keep your peer key and data

Each peer has its own peer key, which signs its captures. It lives in the peer's folder. Anyone who copies that folder can sign captures as your peer. There is no reset that recreates a lost key.

`owc peer stop` stops your peer and keeps its key and captures. Your captures exist only on your machine: losing its disk loses them, and fetching a page again observes a new moment, not the earlier one. Back up the data folder if the captures matter to you.

## Sensitive questions

Queries run on your own peer and are not sent anywhere. Peers answering parts of a query will see those parts once networks share work; the [requirements](network/requirements.md#queries) say so, and you will be told before joining one.

## What trust still requires

A signature identifies which peer made a capture. It does not prove the fetch happened as recorded, or that a page still says the same thing. Check [coverage, freshness and provenance](schema.md#coverage-freshness-and-provenance) before drawing conclusions.
