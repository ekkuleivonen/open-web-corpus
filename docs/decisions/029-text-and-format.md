---
id: 29
title: "What counts as text, and how it is read"
status: decided
topics: [storage, crawling]
summary: "A body is text if it has no control bytes. Its format is proven from the bytes where possible, else taken from the media type, else from an address that ends in .csv or .tsv, else unparsed."
---

# 29. What counts as text, and how it is read

**The text check.** A response is kept if its document has no control bytes: `0x00–0x08`, `0x0B`, `0x0E–0x1A` and `0x1C–0x1F`, the "binary data bytes" of the WHATWG MIME Sniffing Standard. The whole document is checked, not only its start. An empty document is text. Anything else is captured with the error `not_text`, its media type and its size, and no body. The media type never decides what is kept.

**The format.** How a kept document is read is decided once, at capture, in this order:

1. **Proven from the bytes.** After an optional UTF-8 byte order mark and whitespace, a document that starts with one of the standard's HTML patterns, such as `<!doctype html`, `<html` or `<!--`, is `html`, and one that starts with `<?xml` is `xml`. A document that parses whole as JSON, with an object or an array at the top, is `json`.
2. **A proven format beats the media type**, with one exception: when the media type says HTML and the bytes look like XML, it stays `html`.
3. **Otherwise the media type decides**, if it names a format the parsers read: `text/html` is `html`; `application/xml`, `text/xml` and any `…+xml` are `xml`; `text/csv` and `application/csv` are `csv`; `text/tab-separated-values` is `tsv`. JSON is never taken on the media type alone: it is used only when the bytes parse.
4. **Otherwise the address decides, for CSV and TSV only.** File hosts send every file as `text/plain` or `application/octet-stream`. When the media type is one of those two and the path of the capture's address ends in the four characters `.csv` or `.tsv`, in any letter case, the format is `csv` or `tsv`.
5. **Otherwise it is `unparsed`.** No parser reads it. Its text is in `documents`, like that of every kept capture ([decision 45](045-the-whole-text-is-always-there.md)).

The media type and the format are both recorded, so a mismatch can be found with SQL. Rows can always be rebuilt from the kept text, so the rules can grow later without fetching anything again. The media types that pile up under `unparsed` are the candidates for new parsers.

**Accepted for now:** a text document with one stray control byte is not kept. Neither is UTF-16, which uses zero bytes. CSV and TSV sent with the wrong media type from an address that does not end in `.csv` or `.tsv`, and other text sent with the wrong media type, are read as `unparsed`.
