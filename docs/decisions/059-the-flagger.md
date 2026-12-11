---
id: 59
title: "Flags, and the flagger"
status: decided
topics: [queries]
summary: "A capture carries a list of flags that say why it is not the real page. The fetch records what went wrong. The flagger, a versioned list of fixed rules on the status, the headers and phrases in the text, adds bot blockers, login walls, paywalls and empty shells each time the capture is read. pages never points at a flagged capture."
---

# 59. Flags, and the flagger

**Flags.** A capture carries a list of flags, each one a reason it is not the real page. A capture with no flags is the real page, and `pages` points only at those, so a flagged capture never replaces an earlier version of a page. A capture can carry more than one flag: a bot blocker's page sent with status 403 is flagged `http_error` and `blocked`.

One list holds two kinds of flag:

| Flag | What it says | Set by |
|---|---|---|
| `refused` | A rule of the network forbade the fetch | The fetch |
| `network_error` | No whole answer came | The fetch |
| `document_too_large` | The document was over the fetch limit | The fetch |
| `not_text` | The document was not text, so it was not kept | The fetch |
| `http_error` | The status was 400 or more | The fetch |
| `blocked` | A [bot blocker](../glossary.md#bot-blocker)'s page came back (decision 53) | The flagger |
| `login_wall` | A page asking to sign in came back | The flagger |
| `paywall` | A page asking to pay or subscribe came back | The flagger |
| `empty_shell` | A page whose content is filled in later by its scripts came back, without the content | The flagger |

The fetch records at most one flag, in the signed capture record. The flagger adds its own beside it.

**The flagger.** A list of rules, kept in one file in the repository and built into the program. Each rule gives one flag, and has one or more conditions, all of which must hold:

- the status is one of a list of codes;
- a response header is present, or has a given value;
- the text contains a phrase, ignoring upper and lower case.

That is all a rule can say: no patterns, no counting, no scores and no models. A phrase that is not safe on its own gets a second phrase beside it. Several rules may give the same flag.

**Worked out when read.** Flagger flags are not kept anywhere. They are worked out from the record and the kept document each time a capture is read, like `host` or `path`. So a new flagger judges every kept capture again, old ones included, and can move a page in `pages` back to its latest real version. A capture without a kept document is judged by its status and headers alone. A flagged capture keeps its document like any other: a wrong flag is undone by the next flagger, and kept guard pages are what new rules are learned from.

**A missed flag is better than a wrong one.** A real page flagged by mistake drops out of `pages`. A guard page that is missed is only as wrong as before there was a flagger. So the first rules are few and safe, and a rule goes in only if it flags no saved real page.

**The flagger version.** One number, raised whenever the flags of any capture could come out different. A file in the repository lists every saved response in `testdata/` with the flags the flagger gives it, and the flagger version. A test fails when any of them changes, until the version is raised and the file is written again, and the change is read page by page before it goes in. Every rule must flag at least one saved response. A guard page that is not saved yet is added to `testdata/` first.

**Named, not solved.**

- In a network, two peers with different flagger versions can flag the same capture differently.
- Rules that add up a score may come later, if fixed rules turn out too weak.
- The crawl reads only the flag the fetch recorded. A site that answers every request with a bot blocker's page is crawled at its normal pace.
