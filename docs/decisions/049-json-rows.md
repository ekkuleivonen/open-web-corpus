---
id: 49
title: "JSON rows, from documents and from scripts in pages"
status: decided
topics: [storage, queries]
summary: "json has one row per value, as written, for every JSON document and for every script in a page whose whole text is JSON. One reader proves JSON at capture and builds the rows."
---

# 49. JSON rows, from documents and from scripts in pages

`json` has one row per value, and it has two sources.

- **A JSON document:** a capture whose format is `json`.
- **A script in a page:** an HTML `<script>` element, in an HTML or XHTML document and not inside a `<template>`, whose whole text parses as JSON, with an object or an array at the top. Its whole text is its own `text` and `cdata` nodes joined with nothing between them. This is the proof [decision 29](029-text-and-format.md) uses for a whole document, and as there, what the script declares as its `type` is not looked at.

Most JSON on the web sits inside pages: the facts a page states about itself, such as a product and its price, and the data a page's own JavaScript starts from. In the saved responses, 105 of 1,236 scripts are JSON by this proof.

**Which source a row came from** is in `node_index`: the `dom` node of the script, and empty for a JSON document. `value_index` counts through the whole capture, script after script, so a capture id and a `value_index` name one row.

**As written.** `raw` keeps each string, number, `true`, `false` and `null` exactly as it was written, a string with its quotes, so a number is never rounded. It is empty for an object or an array. A name that appears twice in an object gives two rows, and the members of an object keep their order.

**`path`** is written one way: a JSON array with no spaces, in which a name is a JSON string with only `"`, `\` and control characters escaped, a control character always as `\u00` and two lower-case digits, and a step into an array is `null`. The top value has the path `[]` and no parent. Positions in an array count from zero.

**Half a character.** JSON lets a string hold half of a pair of characters, written as an escape such as `\ud800`, which cannot be written as text. Such a document is still JSON. That string has an empty `string_value`, and a name like it keeps the escape in `path`, in lower case.

**One reader.** The same reader proves at capture that a document is JSON and builds the rows. Two readers could disagree, and then a capture would say `json` and have no rows.

**What may surround it.** Only the whitespace JSON itself allows: a space, a tab, a line feed and a carriage return. A document may start with a byte order mark; a script may not.

**How deep.** Up to 128 objects and arrays may sit inside one another. JSON nested deeper is not JSON by the proof: a document that deep has the format `unparsed`, and a script that deep gets no rows. This is part of what counts as JSON here, not one of the limits of [decision 45](045-the-whole-text-is-always-there.md).

**The proof is not the parse.** The fetching peer runs the proof itself, when it decides the format ([decision 29](029-text-and-format.md)). The proof reads the document once and builds no rows, and the 128 bounds what it holds, so it needs no limit. Building the rows is the parse, and that runs under the limits of decision 45. So a JSON document whose parse is stopped already has the format `json`, and keeps it, with no rows.

**Left out, and named:**

- State that a script assigns in JavaScript, such as `window.__STATE__ = {…}`. The script's whole text is not JSON, and cutting the JSON out of it would be guessing.
- JSON inside an attribute.
- The paths are not tidied. Sites write the same fact in different shapes, and a member writes a `path` for each.

**Why rows, when the text is in `documents`.** Rows turn a list into rows without knowing its length, show the shape of an unfamiliar response in one query, and let a question about one field across many captures skip everything else.
