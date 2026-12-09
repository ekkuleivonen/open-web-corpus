---
id: 48
title: "What links holds"
status: decided
topics: [storage, crawling]
summary: "One row per link in a document that points to an http or https address, from HTML, XHTML, sitemaps and feeds. The crawl follows what these rows say, from the same parser."
---

# 48. What `links` holds

`links` has one row for every link in a document that a crawl could follow: one that resolves to an `http` or `https` address with no user name or password in it, which a fetch refuses ([decision 32](032-how-a-fetch-is-made.md)). A link to anything else, such as `mailto:` or `javascript:`, gets no row; it stays in `dom`, in the element's attributes. A link to the page itself, such as `href=""` or `href="#top"`, is a link like any other.

**One finder.** The crawl takes its links from the same parser that makes these rows. What a crawl follows and what `links` shows cannot differ.

**In HTML**, a link is what [decision 36](036-how-a-crawl-runs.md) says a browser navigates to and that sits in the page: `<a href>`, `<area href>`, `<iframe src>`, `<frame src>` and `<meta http-equiv="refresh">`. Nothing inside a `<template>` is a link. A redirect and a `Refresh` header are not in the document, so they are not rows: a redirect is in `captures`.

- An `<a href>` counts whether it is an HTML element or an SVG one, since a browser follows both. `xlink:href` is not read.
- A `<meta>` refresh is read by the HTML Standard's steps for its `content`. One with a number and no address is not a link. One whose address is written and empty, as in `0; url=`, is a link to the page itself.
- **The base.** Links are read against the page's address, or against the first HTML `<base>` that has an `href`. That first one decides even when its address cannot be used, as when it is not `http` or `https` or has a user name or password in it: the page's own address is then used, and a later `<base>` is not looked at.

**In XML**, a link is one of:

- an element that would be a link in HTML, read against the same base: one of those elements in the XHTML namespace, or an `<a href>` in the SVG namespace. Nothing inside an XHTML `<template>` is a link, as in HTML;
- a `<loc>` in a sitemap, at `urlset/url/loc`, or in a sitemap index, at `sitemapindex/sitemap/loc`, with all three elements in the sitemap namespace or all three in none, since many sitemaps leave it out;
- a `<link>` in the Atom namespace that has an `href`, wherever it sits, so also inside an RSS feed;
- a `<link>` directly under a `channel` or an `item` in an RSS feed: with no namespace under an `rss` root, or in the RSS 1.0 namespace under an `rdf:RDF` root.

A link written as text, as in `<loc>` and RSS `<link>`, is the element's own text joined with nothing between its pieces. An address is not prose, so the one-space rule of [decision 47](047-what-dom-holds.md) does not apply.

**The character set of a query.** A character outside ASCII in the part of a link after `?` is written in the bytes of the document's character set ([decision 44](044-how-a-document-becomes-characters.md)), as a browser writes it, so a crawl asks for the address a browser would. On a page in `windows-1252`, `?q=ä` becomes `?q=%E4`. A character that set does not have is written as a browser writes it too: `&#`, its number and `;`, each with `%` in front. The rest of an address is always in UTF-8. This holds for every kind of link.

**`raw_href`** is the link before it is resolved. For a link in an attribute, it is the attribute's value as the tree has it: character references are already read, so `&amp;` is `&`, and whitespace is untouched. For a `<meta>` refresh, it is the address part of its `content`. For a link written as text, it is that text.

**`anchor_text`** is the `text` of an `<a>` as `dom` has it, with every run of whitespace, as Unicode defines whitespace, turned into one space, the ends trimmed, and cut at 512 characters, counted as Unicode code points. It is empty for every other kind of link.

**Accepted for now:**

- `xml:base` is not read. A link in a sitemap or a feed is read against the capture's address. None of the saved feeds has a link that would come out different.
- Every Atom `<link>` counts, whatever its `rel`, so a crawl whose pattern matches may fetch a feed's own address again or a media file. A media file fails the text check and its body is not kept, as when a page links to one.

**Named, not built:** a crawl does not go looking for a site's sitemap. A sitemap is read when a crawl reaches it by a link or a member names its address.
