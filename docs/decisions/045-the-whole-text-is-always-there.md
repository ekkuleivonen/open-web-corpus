---
id: 45
title: "The whole text of every kept capture is in documents"
status: decided
topics: [queries, storage]
summary: "documents has one row per kept capture, with its whole text. What a parser makes of it is extra. A document a parser refuses, or one over a limit, only has its documents row."
---

# 45. The whole text of every kept capture is in `documents`

`documents` has one row for every capture whose text was kept, with the whole text, whatever its format. So the text of anything kept can always be reached with SQL.

The rows a parser makes are extra: `dom` and `links` for HTML and XML, `json` for JSON, `csv` for CSV and TSV. A capture whose format is `unparsed` has only its `documents` row.

**When a parser cannot read a document.** A document its parser refuses, such as XML that is not well formed or CSV with broken quoting, gets no rows from that parser. Neither does a document that would make more rows than the limit for its format. Its text is still in `documents`. A capture whose format is `xml` and that has no rows in `dom` is one the parser did not read. There is no column that says why.

**The limits.** Each format has a limit on the rows one document may make, so that one hostile document cannot fill a peer. The numbers are set in S2, from the saved responses.

**It costs no storage.** The store keeps every document. The `text` column is that document turned into characters by the rule for its format ([decision 44](044-how-a-document-becomes-characters.md)), so a page shows the same characters in `documents` as in `dom`.

This replaces the `unparsed` table, which held the text only of captures that no parser read. The format `unparsed` keeps its name.
