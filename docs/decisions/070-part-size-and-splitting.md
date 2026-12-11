---
id: 70
title: "Parts are sorted stretches of a site, split past 1 GiB"
status: decided
topics: [storage, crawling]
summary: "A site starts as one part and splits when its compressed segments pass 1 GiB and each side keeps at least a quarter of its bytes. Parts are contiguous stretches in sorted order of reversed host labels, path, query, scheme and port. Holders split segments and rows folders locally first, the shelf's catalogue swaps once two confirm matching fingerprints, and one half is moved afterward. Patterns starting with *. must name a site, not a bare suffix or IP address."
---

# 70. Parts are sorted stretches of a site, split past 1 GiB

A site's size is unknown when its first crawl starts. A tiny site should stay in one part, and a giant one has to spread across many peers without tearing any page's history apart.

**How addresses are ordered.** Within a site, every normal-form address ([decision 30](030-normal-form.md)) has an ordering key made of five pieces, compared in turn:

1. Its host name in ASCII form (as in `captures.url`), as labels in reverse order: `shop.eu.example.com` is compared as `com`, `example`, `eu`, `shop`. A trailing dot gives an empty first label, and an IP address is one label as written.
2. Its path, in normal form.
3. Its query, in normal form (empty when there is none).
4. Its scheme (`http` or `https`), so that both schemes for the same host and path sit side by side.
5. Its port (empty for the default port, otherwise decimal digits), so that every distinct normal-form address has its own key.

Each piece is encoded in UTF-8 bytes with `0x00` separators: each host label ends with `0x00`, one extra `0x00` ends the host, then `path 0x00 query 0x00 scheme 0x00 port`. Normal form leaves no raw `0x00` byte in any of these pieces, so plain byte comparison equals piece-by-piece comparison and punctuation such as `-` and `.` never interleaves hosts or paths.

**A part is a stretch of that row.** Every site starts as one part covering every address of the site, with no lower bound and no upper bound. In general, a part is a stretch of the site's ordered row of addresses: from one key `low`, which is in the part, up to another key `high`, which is not, written `[low, high)`. A part is identified by its site and its stretch `[low, high)`, which is kept beside each capture and in each segment's path on disk so segments of different parts never collide. Because every capture of a normal-form address has the same key, a page's whole history always stays in one part.

Together, a site's parts form an unbroken chain from start to end: the first has no lower bound, each part's upper bound equals the next part's lower bound, and the last has no upper bound, with no gap and no overlap. Shelves follow the same layout over reversed site labels ([decision 67](067-sites-share-a-shelf.md)), so one rule and one check serve both.

**Why sorted stretches.** One rule keeps every host, every group of hosts under one name (such as `*.eu.example.com`), and every path prefix within one host (such as `example.com/docs/v2/*`) together in contiguous parts. A query for a small host or path touches only the parts whose stretch overlaps it, while a large host or path spreads across many parts and runs in parallel.

**When a part splits: 1 GiB of compressed segments.** A part splits once the total size of its sealed segments on disk, the compressed bytes peers actually copy, passes **1 GiB**. That threshold, along with the split timeout below, is a starting setting in the network record, to be tuned once real crawls are measured.

**Why copied bytes.** Disk and transfer bandwidth during repair and rebalancing are what make a part too heavy for a peer on a home connection. Measuring sealed segment bytes tracks that cost directly.

**Picking where to cut, and when not to.** Because compressed Parquet bytes are shared across records, the sealing peer adds up each distinct normal-form address's uncompressed record-plus-document bytes across the part's sealed segments, puts those addresses in sorted order, and places the cut just before the address `M` where the running total reaches half. Addresses before `M` stay in `[low, M)`, and `M` and the addresses after it go to `[M, high)`, matching how shelves place a cut ([decision 67](067-sites-share-a-shelf.md)). Every capture of an address is counted as one indivisible unit so it always lands on one side.

A part splits only if each side holds at least a quarter of the part's uncompressed bytes; otherwise the part stays oversized. That single rule prevents empty parts, tiny peels, single-address splits, and repeated splitting around one huge page whose history exceeds the threshold on its own.

**How a split happens.**

1. **Mark splitting and pause leases.** The sealing peer seals the part's open file ([decision 33](033-open-files-and-segments.md)) and picks the cut address `M`. The shelf's active librarian records a splitting entry in the catalogue ([decision 68](068-librarians-agree-by-raft.md)) and pauses handing out new leases for that site while the split runs, so running leases do not time out and refetch pages twice. The sealing peer tells the other holders to split `[low, high)` at `M`, naming the exact sealed segment fingerprints and last sequence number the split covers. A holder that lacks any named segment, or lacks free disk space for the rewrite, declines. Each holder runs at most one split at a time.
2. **Rewrite segments and cut rows folders locally.** Because the current holders already hold every segment on disk, they copy nothing over the network before switching. Each participating holder rewrites those sealed segments into `[low, M)` and `[M, high)`, numbering each new part's captures from 1 in sequence order and cutting segments at 64 MiB of documents so every holder seals identical segments. Rather than parsing every document again, each holder cuts the new rows folders from the old ones by capture id ([decision 57](057-rows-beside-segments.md)), and confirms to the shelf's active librarian only once both the new segments and their rows folders are on disk, naming the new segment fingerprints.
3. **One swap in the catalogue, or abort on timeout.** Once two holders confirm matching segment fingerprints (or one, where a part has only one willing holder; [decision 42](042-copies.md)), the shelf's active librarian commits one swap replacing `[low, high)` with `[low, M)` and `[M, high)`, listed only on the holders that confirmed, and resumes leases. Both new halves keep the old sealing peer until a half is moved. If too few matching confirmations arrive before the split timeout, the librarian aborts the split and resumes leases, and holders delete any uncommitted new parts on abort or when starting up.
4. **Clean up and spread afterward.** The librarian tells the holders when the swap commits, and each deletes the old part once no query that started before then is still running. Afterward, the shelf's active librarian moves one of the two halves to other willing peers with free space using the same copy-and-drop routine used for topping up and repair. A holder that was away during the split is dropped from the new parts on swap and catches up through normal top-up (or rewrites locally if it still holds the old segments).

**No bare-suffix or IP wildcards.** A crawl pattern that starts with `*.` is allowed only when the name that follows is neither all suffix (such as `co.uk`, `com` or `localhost`) nor an IP address (such as `1.2.3.4`). Patterns such as `*.co.uk/*`, `*.com/*`, `*.localhost/*` and `*.1.2.3.4/*` are refused at once. A bare suffix without `*.`, such as `co.uk/*`, is still allowed and maps to the site `co.uk` ([decision 56](056-hosts-is-worked-out-when-asked.md)). A member who wants to crawl many sites under `.co.uk` gives a file of site patterns.

**Why.** One crawl request belongs to one site, with one rate limit, one site minimum, one catalogue entry and one ordered row of parts ([decision 8](008-the-site-is-the-unit.md)). Allowing `*.co.uk/*` as one site would put unrelated sites under one rate limit and split a site such as `bbc.co.uk` across two places if crawled both ways.
