---
id: 47
title: "What dom holds"
status: decided
topics: [storage]
summary: "The whole tree as the parser built it, in eight kinds of node. HTML is read with scripting on. XML is read strictly and may declare no entities. A node's text is a slice of the page's text, with one space where an element begins or ends."
---

# 47. What `dom` holds

`dom` holds the whole tree of an HTML or XML document, one row per node, as the parser built it.

**Eight kinds of node:** `document`, `doctype`, `element`, `text`, `cdata`, `comment`, `processing_instruction` and `document_fragment`. The document is node 0 and has no parent. What sits in a `<template>` hangs under a `document_fragment` beneath that element, as it does in a browser.

**HTML is read the way a browser with scripting on builds it.** The parser adds the `<html>`, `<head>` and `<body>` a page left out and moves what is misplaced, so the tree is the browser's and not the source text. With scripting on, the content of a `<noscript>` is one run of text and not elements. Reading it as elements lets a common tracking snippet swallow the rest of a page. The cost is that links inside a `<noscript>` are not found.

**XML is read strictly.** A document that is not well formed is refused. So is one that declares an entity: that rules out both the entities that make a parser read a file or fetch an address and the ones that expand without end. A document type declaration is recorded and nothing it points to is read. A refused document has no rows in `dom` ([decision 45](045-the-whole-text-is-always-there.md)).

**Text.** A page's text is put together once, and each node's text is a slice of it, marked by the node's `text_start` and `text_end`.

- `text` and `cdata` nodes that are neighbours under the same parent are joined with nothing between them.
- Every other join gets exactly one space. So `<p>Foo<b>bar</b>baz</p>` reads `Foo bar baz`, and two table cells `12` and `34` read `12 34`, not `1234`.
- Whitespace inside a node is kept as written. An empty node adds nothing. A node's text has no added space at its edges.
- The content of `<script>` and `<style>` is text like any other.
- `text_direct` joins the text directly under a node in the same way.

The exact pieces stay in `value`, so a reader who wants another joining can make it.

**Attributes** are a map from name to value. A name with a prefix, such as `xlink:href`, is kept as written.

**Accepted for now:** a space appears where the page had none, as in `H<sub>2</sub>O`, which reads `H 2 O`. Telling the two cases apart takes knowing how a page is laid out, which would be guessing.
