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

- an element in the XHTML namespace that would be a link in HTML;
- a `<loc>` in a sitemap, at `urlset/url/loc`, or in a sitemap index, at `sitemapindex/sitemap/loc`, with all three elements in the sitemap namespace or all three in none, since many sitemaps leave it out;
- a `<link>` in the Atom namespace that has an `href`, wherever it sits, so also inside an RSS feed;
- a `<link>` directly under a `channel` or an `item` in an RSS feed: with no namespace under an `rss` root, or in the RSS 1.0 namespace under an `rdf:RDF` root.

A link written as text, as in `<loc>` and RSS `<link>`, is the element's own text joined with nothing between its pieces. An address is not prose, so the one-space rule of [decision 47](047-what-dom-holds.md) does not apply.

**`raw_href`** is the link before it is resolved. For a link in an attribute, it is the attribute's value as the tree has it: character references are already read, so `&amp;` is `&`, and whitespace is untouched. For a `<meta>` refresh, it is the address part of its `content`. For a link written as text, it is that text.

**`anchor_text`** is the `text` of an `<a>` as `dom` has it, with every run of whitespace, as Unicode defines whitespace, turned into one space, the ends trimmed, and cut at 512 characters, counted as Unicode code points. It is empty for every other kind of link.

**Accepted for now:** `xml:base` is not read. A link in XML is read against the capture's address. None of the saved feeds has a link that would come out different.

**Named, not built:** a crawl does not go looking for a site's sitemap. A sitemap is read when a crawl reaches it by a link or a member names its address.
