---
id: 41
title: "Each peer says which sites it works on"
status: decided
topics: [crawling, peers]
summary: "There is no list of sites that may be crawled. Each peer has one site minimum, 0 by default: how many members must have asked for a site. How many sites link to it is not counted."
---

# 41. Each peer says which sites it works on

Any member can ask for a crawl of any site, and it starts at once. No list says which sites may be crawled, nobody votes on one, and nobody waits.

What differs is which peers do the work. Each peer has a **site minimum**: how many members must have asked for a crawl of a site. A peer fetches and keeps a site only when the site meets it. 0 means no minimum, and it is 0 by default, which is every site. The default is in the network record, `owc peer join` proposes it, and a member can raise it for any of their peers at any time with `owc peer offer`. This is how a member decides what their own connection and disk are used for.

- **A member's own peers always take the member's own crawl requests,** whatever their site minimum: they fetch for them and keep what was fetched. So a member can always bring in a new site.
- **One member counts once,** however many peers they run and however often they ask. A member who wants a site crawled more widely asks for it too.
- A peer announces its site minimum like the rest of what it offers, and a site's librarians hand its work and its copies only to peers whose minimum the site meets, and to the peers of the members who asked for it.
- Keeping a site's catalogue is not covered by the minimum. A librarian holds a site's list of addresses, never its pages.

A site that few peers will work on is crawled more slowly and has fewer copies (decision 42). It gains helpers as more members ask for it.

Accepted: a few members acting together can lift a site past a low minimum. A cautious member sets a higher number.

**Not a minimum: how many sites link to a site.** It was one, with links that visitors posted left out. But those links sit in the pages of every other site, spread over their holders, and every librarian would need the count, even for a site never crawled. That is one more thing to keep in step across the network, for a number a member can already approach by asking. It can come back once members are seen to want it.
