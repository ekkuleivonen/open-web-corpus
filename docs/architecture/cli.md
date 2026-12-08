---
topic: cli
summary: "The commands a member and an admin type."
decisions: [13, 15, 17, 37, 38, 40, 41, 43]
---

# Command line

Everything a member does is a command at the command line, and an AI agent uses the same commands. An agent interface and an app can come later. *(Decided)* The command names below are working names. *(Proposed)*

The [mock session](../mock-session.md) shows each of them in use. In short: install, ask to join (the main network by default), wait for an admin to approve, then query in SQL, ask for crawls, and leave the peer running. More machines can be added later.

## For every member

| Command | What it does |
|---|---|
| `owc init` | Sets up a member's first peer: creates the member key, asks which network to join (the main network by default), states the risks of fetching from this connection, proposes what the peer offers and which sites it works on, and sends the access request. `owc init --network new` starts a network instead. `owc init --code <code>` sets up another of the member's peers. |
| `owc status` | Shows the network, whether the member was approved, the member's peers, whether this peer is open, what it offers and is doing, and the member's own crawl requests with how many copies their sites have. It is also where the network says what it is short of. |
| `owc peers add` | Shows a one-time code for adding another machine as one of the member's peers. The code also carries the member key to the new machine. |
| `owc sql "…"` | Runs a read-only query and prints the rows, followed by a line with the row count and the time taken. |
| `owc crawl <pattern>` | Asks for one crawl of an address pattern. `--limit` caps the pages, `--from` names a starting page, and `--file` takes a file of patterns. In S1 it runs the crawl on this peer, with `--data` naming where the store is, and logs every HTTP request (decision 36). |
| `owc offer` | Changes what the peer offers, such as `--storage 500GB`, and its site minimums, with `--linking-sites <number>` and `--asking-members <number>`. |
| `owc stats` | Shows the numbers a network watches about its connections, such as `owc stats --24h` for the last day, and where the line for reliable peers falls. |
| `owc leave` | Leaves the network gracefully: tells the network, makes sure each part it holds has a copy on another willing peer, closes the router port if the program opened it, and stops. Where no other peer is willing to hold a part, it says so first, and that part leaves the network with the peer. The network's data stays behind in its own folder. |

## For admins

| Command | What it does |
|---|---|
| `owc members requests` | Lists the access requests, each with its member id. |
| `owc members approve <member>` | Approves an access request by signing its member id. |
| `owc members remove <member>` | Removes a member, and with them all their peers. |
| `owc members make-admin <member>` | Makes another member an admin. |
| `owc remove` | Removes a capture, a page or a host: `--capture`, `--page` or `--host`, with an optional `--note`. `owc remove --lift <removal>` lifts an earlier removal. |

## For owners

| Command | What it does |
|---|---|
| `owc network publish` | Publishes a new version of the network record, after its settings were edited. |
| `owc members remove-admin <member>` | Takes the admin role away from an admin. |
| `owc members make-owner <member>` | Makes an admin an owner. |
| `owc members step-down` | Gives up the owner's own role, and leaves them an admin. Nobody else can take the role away. |

## What is not here

- **No email and no accounts.** A newcomer learns of approval from `owc status`.
- **No way to flag or vote.** Only admins remove content.
- **Nothing is attached to results.** Coverage, sources and removals are tables to query.
- **No installer yet.** Installers for the common systems come with the first outside members.
