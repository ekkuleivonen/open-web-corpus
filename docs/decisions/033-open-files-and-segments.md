---
id: 33
title: "Captures land in an open file, then a segment"
status: decided
topics: [storage]
summary: "A capture is recorded once it is flushed to its part's open file, and can be queried from then on. Open files seal into segments at 64 MiB, at the end of a crawl, or when a part splits, named by their captures."
---

# 33. Captures land in an open file, then a segment

A capture counts as recorded once it is written to its part's **open file** and flushed to disk. An open file is written in Arrow's streaming format, so it can be appended to and read back as it grows. Each run of the program starts a new open file and never appends to an old one.

Within a part, every capture has a **sequence number**, from 1, with no gaps. The sequence number and the part are kept beside the signed capture record, not inside it, so a capture's identity depends only on what was fetched, not on where it was filed.

An open file is sealed into a segment, a Parquet file, when the part's open documents would pass 64 MiB, when a crawl ends, or when its part splits ([decision 70](070-part-size-and-splitting.md)). A segment is named by the fingerprint of its capture ids in sequence order, not of its file bytes, so two holders that hold the same captures hold the same segment whatever their files look like.

**Queries read open files too.** A capture can be queried on a holder as soon as that holder has written it to its open file. Each holder builds a capture's rows as it writes it and keeps them beside the open file, and when the open file seals they become the segment's rows folder ([decision 57](057-rows-beside-segments.md)). The rows of an open file are never trusted after a stop: when the store opens again, they are built again from the open file it carries over. While a crawl runs, two holders of a part can answer a moment apart, because a capture reaches one before the other. A sealed segment gives the same answer from every holder, except for a document one holder finished parsing and another stopped ([decision 45](045-the-whole-text-is-always-there.md)).

**Why.** Most crawls are slow. One peer fetches about a page a second from a site, so the open file of a part can take hours to fill, and a crawl that read segments only would show nothing until then. Sealing on a timer as well would make many small segments.

If the program stops in the middle, nothing is cut. When the store opens again, the complete, verified rows of an earlier run's open file are carried into a new open file, and the old one is deleted. The new file is written under a temporary name and renamed once it is on disk, to a name that says which captures it carries, so a carried file that later reads back short is known to be damaged, not cut off. A row that fails its checks is the cut-off end of a write only when it is in the last thing written to its file and no good capture follows it; otherwise the store refuses to open and deletes nothing. Damage to the last capture written to an unfinished open file cannot be told from a write cut off by a stop, so that one capture can be lost, even though recording it had been confirmed. After a failed write, such as a full disk, the store takes no more captures until it is opened again.

In S1, each site is one part. Every capture and segment still carries its part, so signed capture records and capture ids stay unchanged when a part splits; only the segments are rewritten into the two new parts ([decision 70](070-part-size-and-splitting.md)).

An open file is read back by checking that it is laid out exactly as the store writes it, so a stretched length cannot hide the captures after it.

Named, not solved: the store survives a stop at any moment and notices damage inside its files, but not files removed or cut back cleanly by something outside the program. A whole segment removed from the end of a part, with no open file after it, or an open file cut back exactly between two captures, looks the same as a store where nothing more was written, because nothing outside the part keeps count of its captures. Keeping such a count would cost a second flush to disk for every capture. From N1a, copies on other peers are what protect against it. A new version of the Arrow library that lays files out differently would make open files left by an older version look damaged, so the store refuses to open rather than lose anything; seal before upgrading. The crash test uses SIGKILL, which keeps what the operating system has cached, so the flushes to disk are not tested against a power cut.
