---
topic: cli
summary: "The commands a member and an admin type."
decisions: [13, 17]
---

# Command line

Everything a member does is a command at the command line, and an AI agent uses the same commands. An agent interface and an app can come later. *(Decided)* The command names below are working names. *(Proposed)*

The [mock session](../mock-session.md) shows each of them in use. In short: install, ask to join (the main network by default), wait for an admin to approve, then query in SQL, ask for crawls, and leave the peer running.

## For every member

| Command | What it does |
|---|---|
| `owc init` | Sets up a peer: asks which network to join (the main network by default), proposes what the peer offers, and sends the access request. `owc init --network new` starts a network instead. |
| `owc status` | Shows the network, whether the request to join was approved, what the peer offers and is doing, and the member's own crawl requests. It is also where the network says what it is short of. |
| `owc sql "…"` | Runs a read-only query and prints the rows, followed by a line with the row count and the time taken. |
| `owc crawl <pattern>` | Asks for one crawl of an address pattern. `--limit` caps the pages, `--from` names a starting page, and `--file` takes a file of patterns. In S1 it runs the crawl on this peer, with `--data` naming where the store is, and logs every HTTP request (decision 36). |
| `owc offer` | Changes what the peer offers, such as `--storage 500GB`. |
| `owc claims` | Lists the network's claims, with their numbers. |
| `owc flag` | Flags a capture, a page or a host: `--capture`, `--page` or `--host`, with `--claim <number>` and an optional `--note`. |
| `owc principles` | Shows how this peer votes on each claim. `owc principles set <claim> for` or `against` changes one. |
| `owc relay` | Makes this peer also pass traffic for others. |
| `owc leave` | Leaves the network. Its data stays behind in its own folder. |

## For admins

| Command | What it does |
|---|---|
| `owc peers requests` | Lists the peers asking to join, with what each offers. |
| `owc peers approve <peer>` | Approves a peer's request to join, which signs the peer's membership pass. |
| `owc peers remove <peer>` | Removes a peer from the network. |
| `owc peers make-admin <peer>` | Makes another member an admin. |
| `owc network publish` | Publishes a new version of the network record, after its settings were edited. |

## What is not here

- **No email and no accounts.** A newcomer learns of approval from `owc status`.
- **Nothing is attached to results.** Coverage, sources and votes are tables to query.
- **No installer yet.** Installers for the common systems come with the first outside members.
