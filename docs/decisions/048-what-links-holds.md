---
id: 48
title: "What links holds"
status: decided
topics: [storage, crawling]
summary: "One row per link in a document that points to an http or https address, from HTML, XHTML, sitemaps and feeds. The crawl follows what these rows say, from the same parser."
---

# 48. What `links` holds

`links` has one row for every link in a document that resolves to an `http` or `https` address. A link to anything else, such as `mailto:` or `javascript:`, gets no row; it stays in `dom`, in the element's attributes.

**One finder.** The crawl takes its links from the same parser that makes these rows. What a crawl follows and what `links` shows cannot differ.

**In HTML**, a link is what [decision 36](036-how-a-crawl-runs.md) says a browser navigates to and that sits in the page: `<a href>`, `<area href>`, `<iframe src>`, `<frame src>` and `<meta http-equiv="refresh">`, read against the page's address or its first `<base href>`. Nothing inside a `<template>` is a link. A redirect and a `Refresh` header are not in the document, so they are not rows: a redirect is in `captures`.

**In XML**, a link is one of:

- an XHTML element that would be a link in HTML;
- a `<loc>` in a sitemap or a sitemap index, with the sitemap namespace or with none, since many sitemaps leave it out;
- a `<link>` with an `href` in an Atom feed;
- a `<link>` under a `channel` or an `item` in an RSS feed.

A link written as text, as in `<loc>` and RSS `<link>`, is the element's own text joined with nothing between its pieces. An address is not prose, so the one-space rule of [decision 47](047-what-dom-holds.md) does not apply.

**`anchor_text`** is the text inside an `<a>`, with every run of whitespace turned into one space, the ends trimmed, and cut at 512 characters, counted as Unicode code points. It is empty for every other kind of link.

**Named, not built:** a crawl does not go looking for a site's sitemap. A sitemap is read when a crawl reaches it by a link or a member names its address.
