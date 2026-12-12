---
topic: peers
summary: "What one running peer is made of, its key, its folder, and its diary."
decisions: [3, 34, 46, 51, 65, 74, 78]
---

# Peers

A peer is one running copy of OWC. This page describes one peer on its own. How peers will work together is being designed again from the [network requirements](../network/requirements.md) ([decision 78](../decisions/078-the-network-starts-again.md)).

## Parts of a peer

A peer is a single program with these parts.

| Part | Job |
|---|---|
| Fetcher | Requests pages within the rate limits and records every fetch, failed or not. See [crawling](crawling.md). |
| Store | Keeps capture records and their raw text in open files and segments, with a rows folder beside each. See [storage](storage.md). |
| Parsers | Turn each kept document into rows: HTML, XML, JSON, CSV and TSV. Fixed, with one version for all of them. They run in a separate process. |
| Query engine | Runs read-only SQL over the peer's tables, using Apache DataFusion. See [queries](queries.md). |
| Control socket | How the command line and the desktop app talk to the running peer. See [command line](cli.md). |
| Diary | Two files of a fixed size recording what happened to the peer and how long it took. |

## Peer key

Every peer creates an Ed25519 key pair the first time it is created. The private half is its **peer key**, which never leaves the machine. The public half is its **peer id**. Every capture is signed with the peer key, under a label that says what is signed. *(Decided: see decision 34.)*

## Data folder

A machine can keep separate peers, each in its own folder under `<data>/networks/<name>/` with its own peer key, its own captures and its own process. The name only tells the folders apart. *(Decided: see decisions 51 and 74.)*

## The diary

A peer writes one line for each thing that happened to it and each thing that took time. Each line has the time, what happened, how long it took, and the ids it concerns, such as the crawl. The diary is a file of a fixed size in the peer's folder, and when it is full the oldest lines go.

Only the peer's own member reads it, it never leaves the machine by itself, and no query is written in it. In the test world, where every peer is ours, the diaries are collected to follow what happened. *(Decided: see decision 65.)*

### Diary files and lines

The diary is two files in the peer's folder: `diary.jsonl` and `diary.older.jsonl`. Each holds at most 16 MiB. When `diary.jsonl` is full it becomes `diary.older.jsonl`, the lines that were there go, and a new `diary.jsonl` starts, so a peer's diary never takes more than 32 MiB. Each line is one JSON object: `time`, when the line was written, in UTC to the microsecond; `what` happened; `took_ms`, for a thing that took time, which ended at `time`; and the ids it concerns, such as `crawl` and `site`.

A text in a line is cut to its first 4 KiB, so a line stays short however long an address or an error is. Lines are written to the file by a thread of the peer's own. A line is dropped when 4,096 lines are already waiting for it, or when the file cannot be written, so the diary never holds up or fails the work it describes.

A line left half written, by a write that failed or a peer that stopped, is ended where it was cut, so the next line starts on a line of its own. *(Proposed)*

### Diary lines

The diary records events without request or answer bodies.

| `what` | When | Besides the time |
|---|---|---|
| `peer_started`, `peer_stopped` | The peer starts or stops | `peer`; on stopping, how long it ran, and the `problem` if it stopped because of one or could not start |
| `crawl_started`, `crawl_carried_on`, `crawl_ended` | A crawl starts, carries on after a stop, or ends | `crawl`, `pattern`, `from` and `limit`; at the end how it ended (`finished`, `capped`, or `stopped` when the peer stopped or the store failed), how many captures it kept, and how long it ran |
| `fetch` | A crawl fetched a page and parsed what came back | `crawl`, `site`, `address`, the HTTP `status` if one came back, the `problem` (the capture's flag) if there is one, so a fetch cut off after its status has both, `waited_ms` for its turn under the site's pace, `took_ms` from sending the request to the end of the answer, or to where the fetcher stopped reading it, as in the capture's `response_time`, and `parse_ms` for parsing what came back |
