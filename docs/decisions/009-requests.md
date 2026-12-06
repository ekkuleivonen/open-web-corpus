---
id: 9
title: "A request is the one way in"
status: decided
topics: [crawling]
summary: "A member requests an address pattern. The network follows matching links and captures each page once per round. There is no timer."
---

# 9. A request is the one way in

A member requests an address pattern such as `*.example.com/*`, `en.wikipedia.org/wiki/*` or a single address, with an optional `--limit` and `--from`, or a file of up to 10,000 patterns. A round starts at the site's front page, the pattern's fixed part or the page named, follows links matching the pattern and captures each page once. Every request is scheduled at once, and comes back as fast as the network's load allows. There is no timer: to crawl again, request again. Many sites are crawled in parallel.
