---
topic: cli
summary: "The commands a member and an admin type."
decisions: [13, 17, 37, 38]
---

# Command line

Everything a member does is a command at the command line, and an AI agent uses the same commands. An agent interface and an app can come later. *(Decided)* The command names below are working names. *(Proposed)*

The [mock session](../mock-session.md) shows each of them in use. In short: install, ask to join (the main network by default), wait for an admin to approve, then query in SQL, ask for crawls, and leave the peer running. More machines can be added later.

## For every member

| Command | What it does |
|---|---|
| `owc init` | Sets up a member's first peer: creates the member secret, asks which network to join (the main network by default), proposes what the peer offers, and sends the access request. `owc init --network new` starts a network instead. `owc init --code <code>` sets up another peer in the member's group. |
| `owc status` | Shows the network, whether the member was approved, the peers in their group, whether this peer is open, what it offers and is doing, and the member's own crawl requests. It is also where the network says what it is short of. |
| `owc peers add` | Shows a one-time code for adding another machine to the member's group. It runs on a machine that holds the member secret. |
| `owc sql "…"` | Runs a read-only query and prints the rows, followed by a line with the row count and the time taken. |
| `owc crawl <pattern>` | Asks for one crawl of an address pattern. `--limit` caps the pages, `--from` names a starting page, and `--file` takes a file of patterns. In S1 it runs the crawl on this peer, with `--data` naming where the store is, and logs every HTTP request (decision 36). |
| `owc offer` | Changes what the peer offers, such as `--storage 500GB`. |
| `owc claims` | Lists the network's claims, with their numbers. |
| `owc flag` | Flags a capture, a page or a host: `--capture`, `--page` or `--host`, with `--claim <number>` and an optional `--note`. |
| `owc principles` | Shows how the member votes on each claim. `owc principles set <claim> for` or `against` changes one. |
| `owc leave` | Leaves the network. Its data stays behind in its own folder. |

## For admins

| Command | What it does |
|---|---|
| `owc members requests` | Lists the access requests, with what each offers. |
| `owc members approve <key>` | Approves an access request, which signs the member's two keys. |
| `owc members remove <key>` | Removes a member by their member key, or a group by its group key. |
| `owc members make-admin <member>` | Makes another member an admin. |
| `owc network publish` | Publishes a new version of the network record, after its settings were edited. |

## What is not here

- **No email and no accounts.** A newcomer learns of approval from `owc status`.
- **Nothing is attached to results.** Coverage, sources and votes are tables to query.
- **No installer yet.** Installers for the common systems come with the first outside members.
