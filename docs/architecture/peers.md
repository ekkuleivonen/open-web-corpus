---
topic: peers
summary: "What runs on one computer, how much work it can accept and what stays private."
decisions: [3, 5, 6, 12, 34, 41, 46, 51, 58, 65, 74, 78, 81, 82]
---

# Peers

A peer is one running copy of OWC. Start it, ask it to crawl or query, inspect its [status](cli.md#daily-commands) and stop it without losing its data. The terminal and desktop app control the same peer. Neither is another peer.

[Sharing capacity](#sharing-capacity) is planned. A useful contribution need not mean keeping the whole collection online. A laptop may have room for one site’s history and enough upload capacity to return counts, while a home computer can continue a long crawl.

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

The [planned endpoint](../decisions/082-iroh-transport.md) uses that key as Iroh’s `SecretKey`. Its `EndpointId` is the same 32 public bytes, not a lookup from one identity to another. Keep file handling, signing and offline verification in `keys`. Supply Iroh with the same seed at the endpoint boundary. Do not introduce another persistent identity. `captures.peer` still identifies the fetching peer. Losing this key loses both the endpoint identity and the ability to sign as that peer. It does not transfer the [member’s rights](admin.md) to a replacement computer.

Keep distinct signed purposes separate. A capture must be verifiable with the original public key, labelled record, signature and any document after the connection, the peer and even the network have gone. It proves what the peer signed, not what a site really sent.

## Sharing capacity

**Planned.** How does a laptop with room for one more copy say yes to one peer and no to another? Today the [running peer](../../crates/owc/src/daemon.rs) starts work for local clients. The [parser](storage.md#parsing-isolation) and [query engine](queries.md#limits-and-failures) limit individual operations. Two simultaneous queries can each budget half the machine’s memory. Those limits alone cannot bound the total.

**Proposed.** Make the limit useful on one computer first. A person should be able to see how much space remains for new captures and why a crawl paused. When another computer asks for work, use the same check. Compare completed local and remote work and time waiting for a refusal under the same budget. A peer that stays within its limits by refusing everything has not shown a benefit.

Let the computer paying the cost decide. Start from the [hardware and bandwidth](../decisions/040-protecting-the-connection.md) the person offers. Work out local limits on retained and temporary disk use, upload and download rates, concurrent work and memory for that work. Show the limits, actual use, outstanding [reservations](../glossary.md#reservation) and reasons for refusal locally. State what is measured: limiting application bytes is not a ceiling on all network traffic, nor is a query memory pool a bound on the whole process.

1. [Ask over Iroh](../network/iroh.md#ask-one-peer) for specific work, not a capacity report. For a copy, send the capture id, site and bounded sizes before the body. Check [permission](networking.md#permission-to-do-work), site eligibility and whether it is already held.
2. Check and reserve together. Local work and all remote callers draw from the same limits. Charge disk against both the configured allowance and actual free space. Include partial transfers, rows, temporary rewrites and files still held by readers. Limit each stage as it grows: a small document can produce many rows. If a crawl’s final size is unknown, reserve the next bounded step, not the entire site.
3. Reply ready, busy or refused with a reason. A ready reply permits a transfer; only [verified storage](storage.md#keeping-copies) confirms a copy. If busy, try another eligible peer. A timeout says nothing about free space. Report which resource ran out and where, not that every peer is full.
4. Release unused reservations when the work stops, not just when the caller disconnects. A crawl accepted for later completion outlives its caller. On restart account for files and continuing work before accepting more. Lowering a limit below current use blocks growth; never erase history to fit.

An [offer](../glossary.md#offer) can help choose whom to ask. Two senders can both rely on the same advertised space, so neither a Docs entry nor a Gossip announcement replaces the local check. Start with direct requests. If refusals cost too many round trips, compare including a small capacity hint in replies with letting idle peers ask for work. Measure attempts, bytes and time per acceptance.

For concurrent queries, compare limiting the number admitted with sharing a DataFusion memory pool as well. Keep each query’s own limits. A [site’s shared pace](crawling.md#site-rates) and a network’s [minimum contribution](../decisions/006-shared-by-default.md) are separate rules.

**Experiment, not run.** Have two peers offer different captures to a third with room for only one, including room to build rows. Lose the final reply, restart the receiver and retry. Pass if only one body starts, one verified copy occupies space, the retry discovers it and no reservation leaks. Then lower the limit: the copy stays readable and a new transfer is refused. A full transfer buffer must not prevent a bounded refusal.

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
