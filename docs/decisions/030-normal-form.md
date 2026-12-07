---
id: 30
title: "Every address has one normal form"
status: decided
topics: [crawling]
summary: "Addresses are tidied by fixed rules before a crawl checks whether it has seen them. Case in the path, trailing slashes and www are left to the site's redirects."
---

# 30. Every address has one normal form

Before a crawl checks whether it has seen an address, the address is put into its normal form, and the crawl fetches that, once. Patterns are matched against the normal form. `captures.url` holds it, and `captures.requested_url` keeps the address as it was linked, so a rule that turns out wrong shows in the data and can be fixed in a later version.

**Always:**

- The scheme and host name are lowercased.
- The default port is removed: `:80` for `http`, `:443` for `https`.
- The `#fragment` is removed.
- `.` and `..` are resolved in the path.
- Percent-encoding is made consistent: characters that need no encoding are decoded, such as `%7E` to `~`, and the hex digits of the rest are uppercased.
- An empty path becomes `/`.

**Also, beyond the standards:**

- Query settings are sorted by name. Settings with the same name keep their order.
- Tracking settings are removed: any name starting with `utm_`, and `gclid`, `fbclid`, `msclkid`, `mc_eid` and `mc_cid`.
- Session ids are removed, under names that mean nothing else: `PHPSESSID`, `JSESSIONID` (also as `;jsessionid=…` in the path), names starting with `ASPSESSIONID`, `CFID` and `CFTOKEN`.
- An empty query is removed.

**Left as written:** upper and lower case in the path and query, which often name different pages; and a trailing slash and `www.`, which sites that treat them as the same nearly always redirect. The crawl follows the redirect, so the site gives the right spelling.

**Accepted for now:** a site that adds other session ids or tracking settings to every link makes new addresses without end. The page cap ends the crawl, and the lists grow once real crawls show which names to add.
