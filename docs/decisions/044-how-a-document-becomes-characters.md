---
id: 44
title: "How a document becomes characters"
status: decided
topics: [storage]
summary: "Each format has one fixed order for finding its character set: the byte order mark, the header, what the document says of itself, then UTF-8. Nothing is guessed from the bytes."
---

# 44. How a document becomes characters

A document is bytes. Before a parser reads it, the bytes are turned into characters by one fixed rule for its format. The first step that gives an answer decides.

| Format | The order |
|---|---|
| `html` | A UTF-8 byte order mark, then the character set in the `Content-Type` header, then a `<meta>` that names one in the first 1024 bytes, then UTF-8 |
| `xml` | A UTF-8 byte order mark, then the header, then the `encoding` in the `<?xml … ?>` declaration, then UTF-8 |
| `json` | Always UTF-8, after an optional byte order mark. The header is not read. |
| `csv`, `tsv`, `unparsed` | A UTF-8 byte order mark, then the header, then UTF-8 |

Character sets go by the names in the WHATWG Encoding Standard, and a name that is not on its list is skipped. Nothing is guessed from the bytes.

Bytes that do not decode are replaced. XML is the exception: its parser refuses a document with such bytes ([decision 47](047-what-dom-holds.md)).

The header is in the signed capture record and the document is kept as it came, so every holder gets the same characters.

**Why UTF-8 comes last.** A browser falls back to an older character set that depends on its user's language. Most pages that name no character set are UTF-8, and a rule that depends on who is reading cannot be the same on every machine.

**Accepted for now:** a page in an older character set that names it nowhere comes out garbled. The document is kept as it came, so it can be decoded again by a better rule. UTF-16 is not kept at all ([decision 29](029-text-and-format.md)).
