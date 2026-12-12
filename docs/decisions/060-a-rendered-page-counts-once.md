---
id: 60
title: "A rendered page counts once"
status: decided
topics: [crawling]
summary: "A page rendered in a browser counts as one request against the rate limits, however many files the browser loads for it. The browser does not load images, video or fonts. The slowdown a peer makes by itself counts every answer the browser gets from the site."
---

# 60. A rendered page counts once

A browser loads many files for one page: scripts, styles, images and data, often 50 to 100 requests, many of them to the same site.

**A rendered page counts as one request** against both rate limits ([decision 10](010-two-rate-limits.md)). Counting every file would make rendering about 50 times slower: a site limited to 10 requests a second would take 58 days for 1,000,000 pages.

**The browser does not load images, video or fonts.** These files are outside the corpus's text scope, and skipping them reduces requests to the site.

**The slowdown still watches every answer.** A peer slows down for a site by itself when an answer says "too many requests", is a server error, or is much slower than the site's recent ones. For a rendered page, that is every answer the browser gets from the site, not only the page's own.

**What this costs.** A site receives more requests than its limit says, as many as a page loads. The slowdown responds to signs of strain, but the rate limit does not bound the number of browser requests.
