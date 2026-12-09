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

**The limits.** Each table has limits on how many rows one capture may make and on how much text those rows may hold, and `dom` has one on how deep its tree may go, so that one hostile document cannot fill a peer or stop it. A capture over a limit has no rows in that table: not the first part of them, none. `links` and the JSON in a page's scripts are read from the tree, so a page with no rows in `dom` has none in `links` or `json` either.

**The numbers.** The limits are settings of a network, kept in its network record and the same for every peer of that network, so every holder of a document reaches the same verdict. Until a network record sets others, the program uses these, the same for every table: one capture may make up to 1,000,000 rows, holding up to 64 MiB of text, which is 67,108,864 bytes. In `dom`, a node may sit up to 256 levels below the document node.

- **Where they come from.** The largest saved response makes 50,092 rows in `dom` and holds 4.3 MiB of text, and the deepest saved tree is 32 levels. The densest saved page has a row for every 12 bytes, and the densest saved JSON has 4.6 bytes of counted text for every byte of document. At those rates a document at the 10 MiB limit of a fetch ([decision 32](032-how-a-fetch-is-made.md)) needs about 840,000 rows and 46 MiB of text, which is under the limits. So they refuse documents built to be hostile. Of the real documents under 10 MiB that we went looking for, the largest we could find, they refuse three: map files in JSON, the largest of which needs 1,463,840 rows from 3.5 MiB.
- **What they cost.** Memory follows rows and time follows depth. With these numbers the worst page we could build takes about 1.1 GiB while it is parsed, and about a second. With no limits, a 10 MiB page can make 5 million rows and take 3.5 GB.
- **Two things are not counted,** and are left alone because the size of a document already bounds them below that: the cells of a CSV file that have nothing in them, which cost up to 580 MiB, and the attributes of one XML element, up to 250 MiB.
- **Other limits give other rows.** So each set of rows is kept with the limits it was built under, beside the parser version ([decision 46](046-one-parser-version.md)). The program's own numbers are part of the program, and changing them raises the parser version. A network record that sets other limits does not.

**How text is counted.** Every peer must reach the same verdict, so the count is fixed: the bytes, in UTF-8, of every text value in every row of the table, as a query would read them. A `path` in `json` counts once for each row it is in, and so does a namespace in `dom`. The names and values of attributes count. Two things do not: the fixed words of a `kind`, and the `text` of a node in `dom`, which is a slice of the page's text. The page's text counts once.

JSON has no limit of its own on depth beyond the 128 that [decision 49](049-json-rows.md) fixes.

**When it is counted.** While the document is read, so that reading can stop the moment a limit is passed. An HTML parser sometimes makes a node and then drops it, or moves it to a shallower place, as a browser does with misplaced elements. Such a node still counts, at the depth it was first placed. So in rare cases a page whose finished tree is just under a limit has no rows.

**It costs no storage.** The store keeps every document. The `text` column is that document turned into characters by the rule for its format ([decision 44](044-how-a-document-becomes-characters.md)). The parsers start from the same characters. What they build can differ: where the text of a page has `&amp;`, `dom` has `&`.

This replaces the `unparsed` table, which held the text only of captures that no parser read. The format `unparsed` keeps its name.
