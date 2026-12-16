# What people want to do with Open Web Corpus

Our ambition for 2036 is that anyone can investigate the public web at scale, on their own or with help from an AI agent.

A journalist saves the terms of 5,000 companies to investigate AI training. A year later, a consumer group asks which companies made it harder to cancel. Some of the old terms have disappeared. We want the group to be able to ask its question of the pages the journalist already saved.

## What I can do today

- **Collect public pages.** Save one page or follow links within a site. Choose where to start and when to stop. See which captures failed, redirected or returned a challenge.
- **Keep history.** Fetch a page again without losing the earlier version. Check the address, time and source of each capture. Read the original text even when OWC couldn’t turn it into tables.
- **Ask a new question without fetching the pages again.** Use SQL to compare versions, follow links and inspect HTML, JSON and CSV. Check how much I collected and how recent it is before drawing conclusions.
- **Explore saved pages.** In builds from `main`, [follow a link to another site](running-a-peer.md#explore-indexed-pages), inspect a capture, then open a SQL draft to find the same tag, JSON path or column across that site.
- **Check a crawl from another computer.** In builds from `main`, [ask how many captures were saved and indexed](running-a-peer.md#check-crawl-progress), even before any page is ready. Another holder can show the last known progress after the starter stops.
- **Run the collection myself.** Start or stop a peer, see what it’s doing and return to the saved pages later. A peer is one running copy of OWC. On a network of one, crawls and SQL run locally. In builds from `main`, [willing peers can fetch pages for the same crawl](running-a-peer.md#share-a-crawl) while the peer I asked keeps the queue.
- **Save originals on another computer.** In builds from `main`, I can [use a trusted peer’s archive space](running-a-peer.md#where-the-first-copy-goes) and [query a capture from any peer](running-a-peer.md#where-to-query-a-capture), even before the archive seals.
- **Ask from any peer.** In builds from `main`, I can [read headings or count matches](running-a-peer.md#ask-from-any-peer) across published indexes without downloading the collection. I can see how many archived captures the answer covers while more are being indexed. An unavailable part is an error, not zero matches.
- **Catch up without a recrawl.** In builds from `main`, a peer can [fill gaps in the index](running-a-peer.md#fill-gaps-from-sealed-archives) or build a new parser version from a sealed original or replica, even with the fetching computer offline.
- **Plan a query.** In builds from `main`, a Rust client can [find parsed parts](running-a-peer.md#find-parsed-parts-before-running-sql) for a site or URL, including which peers have them and what is still pending, without downloading rows.
- **See what peers contribute.** In builds from `main`, [open Network](running-a-peer.md#see-what-peers-contribute) to see recent contributions by IP country, how much CPU, memory and storage OWC uses and how my connected peer compares.
- **Recognise my peers.** In builds from `main`, I can [add my computers to one fleet](running-a-peer.md#add-my-computer), [check their logs and edit contributions](running-a-peer.md#manage-my-fleet) without switching peers, invite someone into their own fleet, see which fleet started a crawl and which fetched each page, remove a peer ID and recover my fleet.
- **Keep a second copy.** In builds from `main`, I can [invite a trusted computer](running-a-peer.md#invite-another-computer), check whether it has a confirmed copy and read the original response there offline. The archive copy doesn’t include SQL tables. A [separate parsed copy](running-a-peer.md#query-a-parsed-copy) can answer for the same captures without the archive when the network can confirm coverage.

[Try a first query](getting-started.md) · [Run a peer](running-a-peer.md) · [Explore the tables](schema.md)

## What I’d like to do

These are goals, not promises about how they will work or the order we’ll build them in.

### Collect more

- Start collecting pages, turn off my computer and let the work continue. Check the result tomorrow. If I lose the reply, find out what happened without starting a second crawl.
- Collect more distinct pages before a deadline, across many sites or within one large site, without increasing the load a site allows.
- Compare the public versions of a page seen from different places. Tell where and when each was seen.
- Read public pages that need a browser to show their text. Respect site rules and never bypass a login, paywall or bot challenge.

### Keep evidence I can still use

- Get a copy of pages other peers collected. Check it and ask questions about it offline. Know when the copy is complete and when it’s ready to query.
- Keep more history than fits on one disk. Keep related pages and versions close enough to compare them quickly.
- Survive the loss of a computer. Tell which pages are protected, which I can read now and which need another copy. Warn me before I give up the last copy.
- Check that a copy is unchanged and who collected it. Distinguish two copies of one capture from two captures of the same page.

### Ask bigger questions

- Answer questions that would run out of memory or take too long on one machine. Get the same answer for the same evidence, however the work is divided.
- Know when evidence is missing. Never mistake an incomplete answer for “no matches” or count the same capture twice after a retry.
- Let other people investigate the same pages at the same time. Reuse useful work from earlier questions without exposing someone else’s private questions.

### Take part on my terms

- Use an ordinary computer, including a Windows machine. Move between networks, sleep and reconnect without changing my home router or relying on one company’s service.
- Set limits on disk space, computing and bandwidth. See what’s in use and why work stopped. Keep reading saved pages when there’s no room for more.
- Choose whom to work with and what they may do. Understand what others and websites can see about me before I agree. Withdraw permission and leave without giving anyone control of my computer.
- Agree with others on what we collect and remove. Honour removals even after time offline. Keep working together if the person who started the collection leaves.

[What would you like to investigate?](https://github.com/ekkuleivonen/open-web-corpus/discussions/categories/ideas)
