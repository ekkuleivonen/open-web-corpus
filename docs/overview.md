# What people want to do with Open Web Corpus

Our ambition for 2036 is that anyone can investigate the public web at scale, on their own or with help from an AI agent.

A journalist saves the terms of 5,000 companies to investigate AI training. A year later, a consumer group asks which companies made it harder to cancel. Some of the old terms have disappeared. We want the group to be able to ask its question of the pages the journalist already saved.

## What I can do today

- **Collect public pages.** Save one page or follow links within a site, including JavaScript-rendered pages. Choose where to start and when to stop. See which captures failed, redirected or were flagged as blocked, login-walled, paywalled or empty.
- **Find a saved crawl.** [Look up a saved crawl](running-a-peer.md#find-a-saved-crawl) on this computer to see how many captures it has collected and how many are ready to query, without visiting the site. Once another peer has saved it, the starter can disconnect. After a restart or a change of dispatcher, collection can carry on from saved work.
- **Keep history.** Fetch a page again without losing the earlier version. Check the address, time and source of each capture. Read the original text even when OWC couldn’t turn it into tables.
- **Ask a new question without fetching the pages again.** Use SQL to compare versions, follow links, [pick out parts of a page with CSS selectors](schema.md#pick-elements-with-css) and inspect HTML, JSON and CSV. Check how much I collected and how recent it is before drawing conclusions.
- **Browse saved pages.** [Look up a URL or search saved pages](running-a-peer.md#browse-saved-pages) with `owc query` or **Browse**, read rendered content offline, step through capture history, follow incoming and outgoing links, inspect indexed rows and jump straight to **SQL** or **Agent**.
- **Turn a highlight into a table.** Highlight one thing in **Browse**, such as a book in a catalogue. OWC tints the others like it, and one click [lays them all out as a table](running-a-peer.md#make-a-table-from-a-highlight), from every saved page of the site, without AI. Keep it as a view that picks up new pages by itself.
- **Investigate with an AI harness.** Switch to **Agent** in a **Research** (or click **Ask Agent** from **Browse**), or connect your own MCP client with `owc mcp`, to [investigate the corpus with your local AI harness](running-a-peer.md#ask-with-an-ai-harness), pipe SQL results into inline charts, maps and clickable evidence tables, and approve targeted gap-fill crawls. When SQL fails, click [**Fix SQL**](running-a-peer.md#fix-sql) for a correction beside the editor.
- **Run the collection myself.** Start or stop a peer, see what it’s doing and return to the saved pages later. A peer is one running copy of OWC. On a network of one, my peer is the only ranked holder, so crawls and SQL run locally. [Ranked fetchers can collect pages for the same crawl](running-a-peer.md#share-a-crawl) while the site’s dispatcher keeps the queue.
- **Keep a second copy.** I can [invite another computer](running-a-peer.md#invite-another-computer). OWC [ranks peers separately](running-a-peer.md#how-holders-keep-a-site) for archiving, building tables, dispatching and fetching. A peer can keep a copy without building tables, or answer questions without keeping the archive.
- **Ask from any peer.** I can [read headings or count matches](running-a-peer.md#ask-from-any-peer) across sites without downloading the collection. I can see how many archived captures the answer covers while more are being indexed. I can see whether all peers answered by comparing the number of replies with the number expected.
- **See what peers contribute.** [Open Network](running-a-peer.md#see-what-peers-contribute) to see recent contributions by IP country, how much CPU, memory and storage OWC uses and how my connected peer compares.
- **Recognise my peers.** I can [add a computer with one address](running-a-peer.md#add-my-computer), [check its logs and change what it may use](running-a-peer.md#manage-my-computers), [move all my computers to another network](running-a-peer.md#move-to-another-network) with their pages, invite someone into their own fleet, see which fleet fetched each page, and [remove a computer](running-a-peer.md#recognise-remove-or-recover-peers) without losing pages.
- **Keep OWC up to date.** I can [check the installed version and upgrade](running-a-peer.md#keep-owc-up-to-date) from the CLI (`owc update`) or one click in the desktop app, and let the rest of my fleet automatically follow once one peer moves to a newer release.

[Try a first query](getting-started.md) · [Run a peer](running-a-peer.md) · [Explore the tables](schema.md)

## What I’d like to do

These are goals, not promises about how they will work or the order we’ll build them in.

### Collect more

- Follow matching links more than one step into another site.
- Collect more distinct pages before a deadline, across many sites or within one large site, without increasing the load a site allows.
- Compare the public versions of a page seen from different places. Tell where and when each was seen.

### Keep evidence I can still use

- Check how many copies are safe, choose a copy target and repair a damaged index from another computer.
- Get a copy of pages other peers collected. Check it and ask questions about it offline. Know when the copy is complete and when it’s ready to query.
- Keep more history than fits on one disk. Keep related pages and versions close enough to compare them quickly.
- Survive the loss of a computer. Tell which pages are protected, which I can read now and which need another copy. Warn me before I give up the last copy.
- Check that a copy is unchanged and who collected it. Distinguish two copies of one capture from two captures of the same page.

### Ask bigger questions

- Find out which peers could answer a question before running it. Check coverage against a record independent of the answering holders.
- Answer questions that would run out of memory or take too long on one machine. Get the same answer for the same evidence, however the work is divided.
- Know when evidence is missing. Never mistake an incomplete answer for “no matches” or count the same capture twice after a retry.
- Let other people investigate the same pages at the same time. Reuse useful work from earlier questions without exposing someone else’s private questions.

### Take part on my terms

- Choose individual jobs for a peer, including keeping tables without the archive.
- Use an ordinary computer, including a Windows machine. Move between networks, sleep and reconnect without changing my home router or relying on one company’s service.
- Set limits on disk space, computing and bandwidth. See what’s in use and why work stopped.
- Choose whom to work with and what they may do. Understand what others and websites can see about me before I agree. Withdraw permission and leave without giving anyone control of my computer.
- Agree with others on what we collect and remove. Honour removals even after time offline. Keep working together if the person who started the collection leaves.

[What would you like to investigate?](https://github.com/ekkuleivonen/open-web-corpus/discussions/categories/ideas)
