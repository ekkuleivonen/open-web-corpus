---
topic: cli
summary: "The commands a member and an admin type."
decisions: [13, 15, 17, 20, 36, 37, 38, 40, 41, 43, 51, 61, 74, 78]
---

# Command line

Everything a member does is a command at the command line, and an AI agent uses the same commands. The [desktop app](gui.md) talks to a peer the same way. *(Decided)* One `owc` binary runs both each peer (`owc peer run`) and the short-lived commands that talk to it over its control socket ([decision 51](../decisions/051-peer-process-and-control.md)). *(Decided)*

Every command accepts two global flags:

- `--data <dir>`: where OWC keeps its data. It defaults to `~/.local/share/owc` on Linux and macOS, worked out from `HOME` alone, so the desktop app and every terminal find the same peers ([decision 74](../decisions/074-one-data-folder.md)). Each network lives in its own folder under `<data>/networks/<name>/`. *(Decided)*
- `-n`, `--network <name>`: which network to act on (uses the network selected with `owc network use`, or `owc-main` when none is selected).

The [mock session](../mock-session.md) shows each command in use. In short: install, join a network (the main network by default), wait for an admin to approve, then query in SQL, ask for crawls, and leave the peer running. More machines and more networks can be added later.

## Reads for the desktop app

These two commands read files on the computer where `owc` runs, even if the peer is stopped. Neither starts a peer nor changes the terminal’s selected network. The app runs the bundled `owc` locally or `"$HOME/.local/bin/owc"` over SSH. This is separate from `--peer` ([decision 78](../decisions/078-structured-network-and-diary-reads.md)).

`owc network list --json` returns the networks in name order. `controlProtocol` is the version supported by this executable, not necessarily by an already running peer. An empty `networks` array means none are configured. `state` describes the peer: `running` means its status matches the files, `stopped` means no listening socket, and `unresponsive` means the peer did not give a matching answer within two seconds. Without `--json` the usual list still marks the selected network.

```json
{"version":1,"controlProtocol":7,"networks":[{"name":"lab","networkId":"<network id>","peerId":"<peer id>","state":"stopped"}]}
```

`owc --network lab peer diary --json --limit 1` returns the newest complete entries first, across both diary files. The limit is 1 to 250 and defaults to 250. Each entry has an opaque `id` that follows it through rotation and `fields` containing the original diary object. Incomplete or malformed lines are skipped.

```json
{"version":1,"networkId":"<network id>","peerId":"<peer id>","entries":[{"id":"123:0","fields":{"time":"2026-12-12T01:00:00.000Z","what":"peer_started","peer":"<peer id>"}}]}
```

The placeholders stand for 64 hexadecimal digits. `networkId` is `null` for a local store that has not joined a network. Both commands write one JSON object to standard output on success. A read failure gives a nonzero exit status and a diagnostic on standard error. A failed command, incomplete reply or unsupported version is not an empty result.

## Daily commands

| Command | What it does |
|---|---|
| `owc status` | Shows the network, whether the member was approved, the member's peers, whether this peer is open, what it offers and is doing, and the member's own crawl requests with how many copies their sites have. It is also where the network says what it is short of. Before networking is built, it shows the network, this peer's id and how many crawls are running. As it stands, it shows this peer's reach, the peers it is connected to, its [neighbours](../glossary.md#neighbour) and open lines, and how many announcements it holds with the start of their fingerprint, so two peers that hold the same announcements show the same fingerprint. *(Proposed)* |
| `owc sql "…"` | Runs a read-only query (or `--file <path>`) and prints the rows, followed by a line with the row count and the time taken. |
| `owc crawl <pattern>` | Asks for one crawl of an address pattern. `--limit` caps the pages, `--from` names a starting page, and `--file` takes a file of up to 10,000 patterns, one per line, each with its own `--limit` or `--from` if wanted. A file with a line it cannot read is refused whole, naming the line. Before networking is built, it asks the running peer over its control socket to crawl every pattern locally at once, streams every HTTP request, and prints a line for each pattern when its crawl ends (decisions 36 and 51). |
| `owc stats` | Shows the numbers a network watches about its connections, such as `owc stats --24h` for the last day, and where the line for reliable peers falls. |

## Peers (`owc peer`)

Commands that act on a single peer default to this machine's peer in the selected network, and will accept `--peer <id>` to target another of the member's peers once remote control exists.

| Command | What it does |
|---|---|
| `owc peer join` | Sets up a peer on this machine for a network (`--address <addr>` with `--network-id <id>`): creates this network's member key, states the risks of fetching from this connection, proposes what the peer offers and which sites it works on, sends the access request to the admins, with the request's note if given (`--note <text>`, up to 280 characters, [decision 55](../decisions/055-an-access-request-carries-a-note.md)), and starts the peer automatically (`--no-start` skips starting it). `owc peer join --code <code>` links another of the member's machines instead. |
| `owc peer add` | Shows a one-time code for adding another machine as one of the member's peers in this network. The code also carries this network's member key to the new machine. |
| `owc peer list` | Lists the member's peers in the selected network. |
| `owc peer start` | Starts this machine's peer for the selected network in the background and waits until its control socket is ready. |
| `owc peer run` | Runs this machine's peer for the selected network in the foreground, for service managers, containers and debugging, holding its store lock and listening on its control socket. |
| `owc peer stop` | Stops a running peer cleanly: cancels active crawls so they can carry on later, removes the control socket, and releases the store lock. Keeps membership and data intact. |
| `owc peer offer` | Changes what a peer offers, such as `--storage 500GB`, `--bandwidth 50GB/day`, `--cores 4` or `--memory 8GB`, and its site minimum, with `--asking-members <number>`. Sizes are in B, KB, MB, GB or TB, each a thousand of the one before. What is not given stays as it was, and with nothing given it shows the whole offer. Before networking is built, the offer is kept in the peer's folder and `owc status` shows it, and a query may use half of the memory offered (decision 58). |
| `owc peer leave` | Leaves the network gracefully: tells the network, makes sure each part it holds has a copy on another willing peer, closes the router port if the program opened it, and stops. Where no other peer is willing to hold a part, it says so first, and that part leaves the network with the peer. The network's data stays behind in its own folder. |

## Networks (`owc network`)

| Command | What it does |
|---|---|
| `owc network list` | Lists the networks set up on this machine, marking the selected network and showing whether each network's local peer is running, unresponsive or stopped. |
| `owc network use <name>` | Selects an existing network on this machine for commands that omit `-n`. |
| `owc network create <name>` | Starts a new network of one, making you its first owner, and starts its peer automatically (`--no-start` skips starting it). |
| `owc network show` | Prints the current network record. |
| `owc network restart` | Signs a new first list of reliable peers, for when so many of them are lost at once that the list can no longer change (owners). *(Proposed)* |
| `owc network edit` | Opens the network record in an editor, shows the change, and publishes a new version after confirmation (owners). Accepts `--file <path>` and `--yes` for scripts and AI agents. |

## For admins and owners (`owc member` and `owc remove`)

| Command | What it does |
|---|---|
| `owc member requests` | Lists the access requests, each with its member id and the request's note, if there is one. |
| `owc member approve <member>` | Approves an access request by signing its member id. |
| `owc member remove <member>` | Removes a member, and with them all their peers. |
| `owc member make-admin <member>` | Makes another member an admin. |
| `owc member remove-admin <member>` | Takes the admin role away from an admin (owners). |
| `owc member make-owner <member>` | Makes an admin an owner (owners). |
| `owc member step-down` | Gives up the owner's own role, and leaves them an admin. Nobody else can take the role away (owners). |
| `owc remove` | Removes a capture, a page or a host: `--capture`, `--page` or `--host`, with an optional `--note`. `owc remove --lift <removal>` lifts an earlier removal. |

## What is not here

- **No email and no accounts.** A newcomer learns of approval from `owc status`.
- **No way to flag or vote.** Only admins remove content.
- **No separate pause state.** Stopping a peer (`owc peer stop`) is reversible and leaves membership and data intact.
- **Nothing is attached to results.** Coverage, sources and removals are tables to query.
- **No Windows yet.** `install.sh` installs `owc` alone on macOS and Linux, and the desktop installers carry it beside the [desktop app](gui.md#installing-it). Windows waits for its local control transport (#84).
