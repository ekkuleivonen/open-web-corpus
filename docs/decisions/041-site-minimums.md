---
id: 41
title: "Each peer says which sites it works on"
status: decided
topics: [crawling, peers]
summary: "There is no list of sites that may be crawled. Each peer has two site minimums, both 0 by default: how many other sites must link to a site, and how many members must have asked for it."
---

# 41. Each peer says which sites it works on

Any member can ask for a crawl of any site, and it starts at once. No list says which sites may be crawled, nobody votes on one, and nobody waits.

What differs is which peers do the work. Each peer has two **site minimums**:

- how many other sites must link to a site, and
- how many members must have asked for a crawl of it.

A peer fetches and keeps a site only when the site meets both. 0 means no minimum. Both are 0 by default, which is every site. The defaults are in the network record, `owc peer join` proposes them, and a member can raise them for any of their peers at any time with `owc peer offer`. This is how a member decides what their own connection and disk are used for.

- **A member's own peers always take the member's own crawl requests,** whatever their site minimums: they fetch for them and keep what was fetched. So a member can always bring in a new site.
- **One member counts once,** however many peers they run and however often they ask. A member who wants a site crawled more widely asks for it too.
- **Links that visitors posted do not count.** Pages mark them, with `rel="ugc"`, `"nofollow"` or `"sponsored"`. Otherwise posting links on a forum would raise a site's count.
- A peer announces its site minimums like the rest of what it offers, and a site's bookkeepers hand its work and its copies only to peers whose minimums the site meets, and to the peers of the members who asked for it.
- Keeping a site's books is not covered by the minimums. A bookkeeper holds a site's list of addresses, never its pages.

A site that few peers will work on is crawled more slowly and has fewer copies (decision 42). It gains helpers as more sites link to it and more members ask for it.

Accepted: a few members acting together can lift a site past a low minimum, and someone who controls several sites can link to one from all of them. A cautious member sets higher numbers.

Not settled: where the count of linking sites is kept, so that every bookkeeper has it and any member can check it.
