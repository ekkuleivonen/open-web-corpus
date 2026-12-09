---
id: 45
title: "The whole text of every kept capture is in documents"
status: decided
topics: [queries, storage]
summary: "documents has one row per kept capture, with its whole text. What a parser makes of it is extra. A document its parser refuses, or one over a limit, has no rows from that parser."
---

# 45. The whole text of every kept capture is in `documents`

`documents` has one row for every capture whose text was kept, with the whole text, whatever its format. So the text of anything kept can always be reached with SQL.

The rows a parser makes are extra: `dom` and `links` for HTML and XML, `json` for JSON and for the JSON inside pages, `csv` for CSV and TSV. A capture whose format is `unparsed` has only its `documents` row.

**When a parser cannot read a document.** A document its parser refuses, such as XML that is not well formed or CSV with broken quoting, gets no rows from that parser. Neither does a document that is over a limit. Its text is still in `documents`. A capture whose format is `xml` and that has no rows in `dom` is one the parser did not read. There is no column that says why.

**The limits.** Each table has limits on how many rows one capture may make and on how much text those rows may hold, `dom` has one on how deep its tree may go, and one row may hold only so much: an element only so many attributes, and a record of a CSV or TSV file only so many cells. A CSV or TSV file may also hold only so many cells in all. So one hostile document cannot fill a peer or stop it. A capture over a limit has no rows in that table: not the first part of them, none. `links` and the JSON in a page's scripts are read from the tree, so a page with no rows in `dom` has none in `links` or `json` either.

**The numbers.** The limits are settings of a network, kept in its network record and the same for every peer of that network, so every holder of a document reaches the same verdict. Until a network record sets others, the program uses these:

| Limit | Number |
|---|---|
| Rows of one capture in `dom`, `links` or `csv` | 1,000,000 |
| Text of those rows | 64 MiB, which is 67,108,864 bytes |
| Rows of one capture in `json`, the JSON in a page's scripts included | 2,000,000 |
| Text of those rows | 128 MiB, which is 134,217,728 bytes |
| Levels a node in `dom` may sit below the document node | 512 |
| Attributes of one element | 100,000 |
| Cells of one record in `csv` | 100,000 |
| Cells of one CSV or TSV file | 6,000,000 |

- **Where they come from.** They are set for the smallest peer we plan for, with 1 processor and 2 GiB of memory, and from the largest real documents we could find. Of those, 175 fit under the 24 MiB limit of a fetch ([decision 32](032-how-a-fetch-is-made.md)), and every one of them keeps its rows. The limits that come closest are about 1.2 times the largest real need. Up to 24 MiB, the largest needs are 869,827 `dom` rows (the index of the RFCs as XML, 13.1 MiB) and 52 MiB of `dom` text, 1,700,068 `json` rows and 106 MiB of `json` text (a map file of 12.7 MiB), 86,503 `csv` rows and 30 MiB of `csv` text, a depth of 244 (a Wikipedia article with a deep family tree), and 4,445,330 cells in one CSV file (14.5 MiB, 56,270 records of 79 columns, more than half of them empty). The most attributes on one element in the saved responses is 29, and the most cells in one record is 56. The 17 real documents too large to fetch are whole law codes, the largest single-page specifications and package indexes, and large data files, from 26 to 190 MiB.
- **What they cost.** Memory follows rows and time follows depth. The worst real document up to 24 MiB takes 542 MiB while it is parsed, and 0.6 seconds on a fast core. The worst documents we could build, each at most 24 MiB, cost this. "Allocated" is what the parsers asked for; "held" is what the process took from the system for it, which is more when the pieces are many and small.

  | Document | Allocated | Held | Time |
  |---|---|---|---|
  | A page of a million elements with ten attributes each, beside a script of 2,000,000 JSON rows | 1.8 GiB | 2.2 GiB | 2.7 s |
  | A page of a million elements with ten attributes each | 1.5 GiB | 2.1 GiB | 2.7 s |
  | A page whose script is 2,000,000 JSON rows | 1.2 GiB | 1.2 GiB | 0.6 s |
  | 2,000,000 JSON rows, nested as deep as the text allows | 0.8 GiB | 0.9 GiB | 0.6 s |
  | A page of a million links | 0.7 GiB | 0.8 GiB | 1.5 s |
  | A page nested 512 deep, a million rows | 0.5 GiB | 0.5 GiB | 1.9 s |
  | A million XML elements | 0.5 GiB | 0.4 GiB | 0.2 s |
  | 6,000,000 short CSV cells | 0.3 GiB | 0.5 GiB | 0.5 s |

  A peer parses one document at a time. With 2 GiB, it can parse every real document, and every hostile one except a page of many elements with many attributes, which is named below.
- **What the limits on attributes and cells close.** Without them, one XML element with a million attributes took 200 MiB, and one CSV record of ten million empty cells took 576 MiB, though neither passes any other limit. With them, each is refused within a few milliseconds, the XML in under 10 MiB and the CSV in under 4 MiB. Without the limit on the cells of a file, a 24 MiB file of records of 33 empty cells makes 25 million cells and takes 1.2 GiB; with it, the file is refused at the cell that passes 6,000,000, after 0.3 GiB.
- **One cost is not counted closely enough.** An attribute counts as the bytes of its name and value, but keeping it costs about 200 bytes. So a 24 MiB page of a million elements with ten one-letter attributes each passes no limit and takes 2.1 GiB, more than a peer with 2 GiB can give. No real page comes near: the most attributes in one real document up to 24 MiB is 454,652, where that page has 10.5 million.
- **Other limits give other rows.** So each set of rows is kept with the limits it was built under, beside the parser version ([decision 46](046-one-parser-version.md)). The program's own numbers are part of the program, and changing them raises the parser version. A network record that sets other limits does not.

**How text is counted.** Every peer must reach the same verdict, so the count is fixed: the bytes, in UTF-8, of every text value in every row of the table, as a query would read them. A `path` in `json` counts once for each row it is in, and so does a namespace in `dom`. The names and values of attributes count. Two things do not: the fixed words of a `kind`, and the `text` of a node in `dom`, which is a slice of the page's text. The page's text counts once.

JSON has no limit of its own on depth beyond the 128 that [decision 49](049-json-rows.md) fixes.

**When it is counted.** While the document is read, so that reading can stop the moment a limit is passed. An HTML parser sometimes makes a node and then drops it, or moves it to a shallower place, as a browser does with misplaced elements. Such a node still counts, at the depth it was first placed, with its attributes. So in rare cases a page whose finished tree is just under a limit has no rows.

The readers of XML and CSV stop at the attribute or cell that passes a limit, before they read it. The HTML parser hands over an element only once it has read the whole tag, so the attributes of an HTML element are counted then. The attributes a repeated `<html>` or `<body>` adds to the first one count toward that one. The `xmlns` attributes of an XML element are attributes like any other ([decision 47](047-what-dom-holds.md)), so they count.

**It costs no storage.** The store keeps every document. The `text` column is that document turned into characters by the rule for its format ([decision 44](044-how-a-document-becomes-characters.md)). The parsers start from the same characters. What they build can differ: where the text of a page has `&amp;`, `dom` has `&`.

This replaces the `unparsed` table, which held the text only of captures that no parser read. The format `unparsed` keeps its name.
