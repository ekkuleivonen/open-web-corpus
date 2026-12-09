---
id: 47
title: "What dom holds"
status: decided
topics: [storage]
summary: "The tree as the parser built it, in eight kinds of node. HTML is read with scripting on. XML is read strictly and may declare nothing of its own. A node's text is a slice of the page's text, with one space wherever another node lies between two pieces of text."
---

# 47. What `dom` holds

`dom` holds the whole tree of an HTML or XML document, one row per node, as the parser built it.

**Eight kinds of node:** `document`, `doctype`, `element`, `text`, `cdata`, `comment`, `processing_instruction` and `document_fragment`. The document is node 0 and has no parent. What sits in a `<template>` hangs under a `document_fragment` beneath that element, as it does in a browser.

**HTML is read the way a browser with scripting on builds it.** The parser adds the `<html>`, `<head>` and `<body>` a page left out and moves what is misplaced, so the tree is the browser's and not the source text. With scripting on, the content of a `<noscript>` is text and not elements. Reading it as elements lets a common tracking snippet swallow the rest of a page. The cost is that links inside a `<noscript>` are not found.

**XML is read strictly.** A document that is not well formed is refused, and so is one that breaks the rules of namespaces in XML. The `<?xml … ?>` declaration at the start is not a node; any other processing instruction is.

**A document type declaration may name the type and nothing more.** Its name is recorded, and nothing it points to is read. One that holds declarations of its own, between `[` and `]`, is refused. That rules out the entities that make a reader open a file or fetch an address, and the ones that expand without end. It also rules out the declarations that give elements attributes they did not write, which this reader would not show. A refused document has no rows in `dom` ([decision 45](045-the-whole-text-is-always-there.md)).

**Line endings.** In HTML and in XML, a carriage return, alone or before a line feed, becomes a line feed, as both standards say. So the same page gives the same rows whichever line endings it was saved with.

**Text.** A page's text is put together once, and each node's text is a slice of it, marked by the node's `text_start` and `text_end`.

- Two `text` nodes never sit side by side: text with nothing between it is one node, however the parser was handed it.
- A `text` node and a `cdata` node that are neighbours under the same parent, with no other node between them, are joined with nothing between them.
- Every other join gets exactly one space, whatever lies between: an element, a comment or a processing instruction. So `<p>Foo<b>bar</b>baz</p>` reads `Foo bar baz`, `a<!-- x -->b` reads `a b`, and two table cells `12` and `34` read `12 34`, not `1234`.
- Whitespace inside a node is kept as written. An empty `text` or `cdata` node adds nothing and does not break a join: `Foo<![CDATA[]]>bar` reads `Foobar`. An empty element does: `Foo<span></span>bar` reads `Foo bar`. A node's text has no added space at its edges.
- What sits in a `<template>` is part of the page's text.
- The content of `<script>` and `<style>` is text like any other.
- `text_direct` joins the `text` and `cdata` nodes that are a node's own children in the same way, and leaves out what is inside its child elements. For `<p>a<b>x</b>c</p>`, the `text_direct` of the `<p>` is `a c`.
- `text_start` and `text_end` count characters as Unicode code points, from zero. A node with no text has both at the place where the text before it ends.

The exact pieces stay in `value`, so a reader who wants another joining can make it.

**Names.** An element's `name` is its name without any prefix, and its `namespace` is the namespace it belongs to in the tree: every HTML element has the XHTML namespace, and SVG and MathML inside a page have their own. A prefix is not kept as a column. For a `doctype`, `name` is its name, and for a `processing_instruction`, its target. A doctype's two identifiers are not in the rows.

**Attributes** are a map from name to value. A name with a prefix, such as `xlink:href`, is kept as written, and so are the `xmlns` attributes that say what a prefix stands for. They all count toward the limit of [decision 45](045-the-whole-text-is-always-there.md) on the attributes of one element.

**Named, not built:**

- **Entities a document declares for itself.** Honest documents declare a few short ones, such as a feed that declares `&nbsp;`. They could be expanded under the limits of decision 45: the expanded text counts toward the text limit as it is made; each expansion is also charged the bytes of the entity's own text, so that expanding to nothing a billion times is bounded too; an entity that refers to itself is refused; and one that names a file or an address stays refused. It is built once the crawl shows how many documents need it. The text of a refused document is in `documents`, and rows are rebuilt from kept text, so nothing is lost meanwhile.
- **Entities of the well-known document types.** An XHTML page read as XML may use `&nbsp;` or `&copy;`, which only the file its document type points to declares, and that file is never read. Such a page is refused. A browser reads it with a fixed table for those document types, and so could this reader.

**Accepted for now:**

- A space appears where the page had none, as in `H<sub>2</sub>O`, which reads `H 2 O`. Telling the two cases apart takes knowing how a page is laid out, which would be guessing.
- **One tag with very many attributes is slow, and no limit can stop it.** HTML drops an attribute that repeats, so html5ever compares each attribute of a tag with every one before it, before any of the page reaches this reader. The time grows with the square of the number. The limit of decision 45 on attributes bounds what this reader keeps, but not that work: a tag with 100,000 attributes, the most allowed, takes about 2 seconds, and a 10 MiB page with 1.8 million on one tag takes about 16 minutes before it is refused. No real page comes near that: among 199,419 tags in the saved pages, the most attributes on one is 29. Only a page built on purpose does it, so this must be closed before anyone outside the project can request a crawl.
