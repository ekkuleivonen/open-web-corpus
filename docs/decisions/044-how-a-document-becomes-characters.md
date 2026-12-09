---
id: 44
title: "How a document becomes characters"
status: decided
topics: [storage]
summary: "Each format has one fixed order for finding its character set, ending in UTF-8. HTML and XML look at the byte order mark, the header, then what the document says of itself. JSON is always UTF-8. Nothing is guessed from the bytes."
---

# 44. How a document becomes characters

A document is bytes. Before a parser reads it, the bytes are turned into characters by one fixed rule for its format. The first step that gives an answer decides.

| Format | The order |
|---|---|
| `html` | A UTF-8 byte order mark, then the character set in the `Content-Type` header, then a `<meta>` that names one in the first 1024 bytes, then UTF-8 |
| `xml` | A UTF-8 byte order mark, then the header, then the `encoding` in the `<?xml … ?>` declaration, then UTF-8 |
| `json` | Always UTF-8, after an optional byte order mark. The header is not read. |
| `csv`, `tsv`, `unparsed` | A UTF-8 byte order mark, then the header, then UTF-8 |

A byte order mark is removed. It is not part of the text of any format.

Character sets go by the names in the WHATWG Encoding Standard, and a name that is not on its list is skipped. Nothing is guessed from the bytes.

**Names that are never used.** A name that stands for UTF-16 is skipped in every step, and so is one the standard maps to its `replacement`. No kept document is UTF-16, since UTF-16 fails the text check ([decision 29](029-text-and-format.md)), yet pages name it: one of the saved pages is plain ASCII and says `charset=unicode`, which is a name for UTF-16. Read that way it comes out as nonsense.

**The header** is the first `Content-Type` header of the response, the one the media type is taken from. It is read the way the WHATWG MIME Sniffing Standard reads a media type: the value of `charset` may be in quotes, and the first `charset` counts.

**The `<meta>`** is found by the steps the HTML Standard gives for this, "prescan a byte stream to determine its encoding", run over the first 1024 bytes. So `<meta charset>` and `<meta http-equiv="Content-Type">` both count, the first one that names a usable character set wins, and one inside a comment does not count.

**The XML declaration** counts only at the very start of the document, after the byte order mark, as the XML standard has it. Its `encoding` may be in either kind of quote.

**Bytes that do not decode are replaced** in the `text` of `documents`, for every format. The XML parser is stricter: it refuses a document with such bytes ([decision 47](047-what-dom-holds.md)). That document has no rows in `dom`, and its row in `documents` shows the bytes replaced.

The header is in the signed capture record and the document is kept as it came, so every holder gets the same characters.

The character set found here is also the one the query of a link in the document is written in ([decision 48](048-what-links-holds.md)).

**Why UTF-8 comes last.** A browser falls back to an older character set that depends on its user's language. Most pages that name no character set are UTF-8, and a rule that depends on who is reading cannot be the same on every machine.

**Accepted for now:** a page in an older character set that names it nowhere comes out garbled. The document is kept as it came, so it can be decoded again by a better rule. UTF-16 is not kept at all ([decision 29](029-text-and-format.md)).
