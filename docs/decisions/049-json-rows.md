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
- **A script in a page:** a `<script>` in an HTML or XHTML document whose whole text parses as JSON, with an object or an array at the top. This is the proof [decision 29](029-text-and-format.md) uses for a whole document, and as there, what the script declares as its `type` is not looked at.

Most JSON on the web sits inside pages: the facts a page states about itself, such as a product and its price, and the data a page's own JavaScript starts from. In the saved responses, 105 of 1,244 scripts are JSON by this proof.

**Which source a row came from** is in `node_index`: the `dom` node of the script, and empty for a JSON document. `value_index` counts through the whole capture, script after script, so a capture id and a `value_index` name one row.

**As written.** `raw` keeps each value exactly as it was written, so a number is never rounded and a name that appears twice in an object gives two rows. Members of an object keep their order.

**One reader.** The same reader proves at capture that a document is JSON and builds the rows. Two readers could disagree, and then a capture would say `json` and have no rows.

**Limits.** Nesting goes no deeper than 128. A script over that, or over the row limit of [decision 45](045-the-whole-text-is-always-there.md), gets no rows, and its text stays in `dom`.

**Left out, and named:**

- State that a script assigns in JavaScript, such as `window.__STATE__ = {…}`. The script's whole text is not JSON, and cutting the JSON out of it would be guessing.
- JSON inside an attribute.
- The paths are not tidied. Sites write the same fact in different shapes, and a member writes a `path` for each.

**Why rows, when the text is in `documents`.** Rows turn a list into rows without knowing its length, show the shape of an unfamiliar response in one query, and let a question about one field across many captures skip everything else.
