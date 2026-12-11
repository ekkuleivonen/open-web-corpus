---
id: 31
title: "A redirect is a capture, not a page"
status: decided
topics: [storage, queries]
summary: "Each hop of a redirect is a capture of its own address, followed by the crawl. An address whose latest capture is a redirect is not in pages."
---

# 31. A redirect is a capture, not a page

A fetch makes one request. A redirect is an unflagged capture of its own address, recorded with `redirect_url`, where it pointed. The crawl then treats that address like any other link it finds: it puts it in its normal form, checks it against the pattern and against what the crawl has already seen, and fetches it under the site's rate limit. So a chain of three hops makes one capture for each of three addresses, and the page it ends at gets one capture per crawl, as any page does.

`pages` lists an address only when its latest unflagged capture is not a redirect. A page that moves leaves `pages`, and its earlier captures stay in `captures`. So `pages` and its captures are real addresses with their content, and the redirects are there for anyone who asks.
