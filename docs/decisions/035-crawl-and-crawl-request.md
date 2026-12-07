---
id: 35
title: "A crawl, asked for by a crawl request"
status: decided
topics: [crawling]
summary: "Fetching a site by following its matching links is a crawl, and a member asks for one with a crawl request. The command is owc crawl."
---

# 35. A crawl, asked for by a crawl request

Serving crawl requests for a site, by following matching links and capturing each page reached once, is a **crawl**. It used to be called a round. A page crawled three times was part of three crawls, which is how people say it anyway.

A member asks for one with a **crawl request**. It used to be called a request, which was easy to confuse with the HTTP requests a peer sends when it fetches a page. Several crawl requests can be served by one crawl that is already running.

The command is `owc crawl <pattern>`. The column that names a capture's crawl is `crawl`, and the table of crawl requests is `crawl_requests`.
