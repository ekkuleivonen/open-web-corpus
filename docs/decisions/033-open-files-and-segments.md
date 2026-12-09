---
id: 33
title: "Captures land in an open file, then a segment"
status: decided
topics: [storage]
summary: "A capture is recorded once it is flushed to its part's open file. Open files seal into segments at 64 MiB or at the end of a crawl, named by their captures. Queries read segments only."
---

# 33. Captures land in an open file, then a segment

A capture counts as recorded once it is written to its part's **open file** and flushed to disk. An open file is written in Arrow's streaming format, so it can be appended to and read back as it grows. Each run of the program starts a new open file and never appends to an old one.

Within a part, every capture has a **sequence number**, from 1, with no gaps. The sequence number and the part are kept beside the signed capture record, not inside it, so a capture's identity depends only on what was fetched, not on where it was filed.

An open file is sealed into a segment, a Parquet file, when the part's open documents would pass 64 MiB, or when a crawl ends. A segment is named by the fingerprint of its capture ids in sequence order, not of its file bytes, so two holders that hold the same captures hold the same segment whatever their files look like.

**Queries read segments only.** A capture can be queried once its open file is sealed, and in a network once that segment is placed with its holders ([queries](../architecture/queries.md)). The rule is the same for every peer, the one that fetched the page included, so the same query gets the same answer whoever asks. When a crawl ends, everything it captured is sealed, so on the peer that ran it there is nothing more to wait for; in a network the segments still have to be placed. While a long crawl runs, its rows arrive a segment at a time. Named, not built: sealing on a timer as well, if that wait proves too long.

If the program stops in the middle, nothing is cut. When the store opens again, the complete, verified rows of an earlier run's open file are carried into a new open file, and the old one is deleted. The new file is written under a temporary name and renamed once it is on disk, to a name that says which captures it carries, so a carried file that later reads back short is known to be damaged, not cut off. A row that fails its checks is the cut-off end of a write only when it is in the last thing written to its file and no good capture follows it; otherwise the store refuses to open and deletes nothing. Damage to the last capture written to an unfinished open file cannot be told from a write cut off by a stop, so that one capture can be lost, even though recording it had been confirmed. After a failed write, such as a full disk, the store takes no more captures until it is opened again.

In S1, each site is one part. Every capture and segment still carries its part, so splitting a part later does not rewrite what is stored.

An open file is read back by checking that it is laid out exactly as the store writes it, so a stretched length cannot hide the captures after it.

Named, not solved: the store survives a stop at any moment and notices damage inside its files, but not files removed or cut back cleanly by something outside the program. A whole segment removed from the end of a part, with no open file after it, or an open file cut back exactly between two captures, looks the same as a store where nothing more was written, because nothing outside the part keeps count of its captures. Keeping such a count would cost a second flush to disk for every capture. From N1a, copies on other peers are what protect against it. A new version of the Arrow library that lays files out differently would make open files left by an older version look damaged, so the store refuses to open rather than lose anything; seal before upgrading. The crash test uses SIGKILL, which keeps what the operating system has cached, so the flushes to disk are not tested against a power cut.

An unchanged page is still stored again in S1, as each crawl captures a page once. Storing it once, as the [storage](../architecture/storage.md) design proposes, comes with parts and segments across peers in N1a (part 13).
