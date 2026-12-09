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

**The limits.** Each table has limits on how many rows one capture may make, on how much text those rows may hold, and on how deep a tree may go, so that one hostile document cannot fill a peer or stop it. A capture over a limit has no rows in that table: not the first part of them, none. `links` and the JSON in a page's scripts are read from the tree, so a page with no rows in `dom` has none in `links` or `json` either. The numbers are set in S2, from the saved responses.

**It costs no storage.** The store keeps every document. The `text` column is that document turned into characters by the rule for its format ([decision 44](044-how-a-document-becomes-characters.md)). The parsers start from the same characters. What they build can differ: where the text of a page has `&amp;`, `dom` has `&`.

This replaces the `unparsed` table, which held the text only of captures that no parser read. The format `unparsed` keeps its name.
