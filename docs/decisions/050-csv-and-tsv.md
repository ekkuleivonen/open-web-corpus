---
id: 50
title: "CSV and TSV are read strictly"
status: decided
topics: [storage]
summary: "CSV is read by its standard, with commas and double quotes. TSV is split on tabs with no quoting. A file with broken quoting gets no rows. No delimiter is guessed."
---

# 50. CSV and TSV are read strictly

**CSV** is read as its standard, RFC 4180, describes it. Cells are separated by commas. A cell may be wrapped in double quotes, and inside one a doubled quote stands for a quote. Quotes wrap a whole cell or nothing: a quote in the middle of a cell that did not start with one, or anything but a comma or a line ending after a closing quote, breaks the standard. A line ending inside quotes is kept as written. A record ends at a line ending, which may be a line feed, a carriage return or both, unless it is inside quotes.

**TSV** is split on tabs, and its records end at the same line endings. It has no quoting.

- No header row is assumed, and no types are worked out.
- Records may have different numbers of cells. An empty line is a record with one empty cell.
- An empty document has no records. A line ending at the very end of a document does not start another record: `a` followed by one line ending is one record, and followed by two it is two, the second one empty.
- `raw` is the record as written, without its line ending.
- A CSV document whose quoting breaks the standard is refused and gets no rows in `csv` ([decision 45](045-the-whole-text-is-always-there.md)). Every saved response that is read as CSV passes. The one saved TSV response is served as `text/plain` from an address that does not end in `.tsv`, so its format is `unparsed`.

**No delimiter is guessed.** A file that separates cells with semicolons, as many European ones do, comes out as one cell per record. None of the saved responses does this. If the crawl of real sites shows many, one fixed rule on the first line can be added, and rows are rebuilt from the kept text.
