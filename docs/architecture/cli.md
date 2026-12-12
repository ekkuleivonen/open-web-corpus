---
topic: cli
summary: "The commands a member and an admin type."
decisions: [13, 15, 17, 20, 36, 37, 38, 40, 41, 43, 51, 61, 74, 78]
---

# Command line

Everything a member does is a command at the command line, and an AI agent uses the same commands. The [desktop app](gui.md) talks to a peer the same way. *(Decided)* One `owc` binary runs both each peer (`owc peer run`) and the short-lived commands that talk to it over its control socket ([decision 51](../decisions/051-peer-process-and-control.md)). *(Decided)*

Every command accepts two global flags:

- `--data <dir>`: where OWC keeps its data. In v0.1.0 the default is `$XDG_DATA_HOME/owc` when `XDG_DATA_HOME` is non-empty, otherwise `~/.local/share/owc`. Builds from `main` use `~/.local/share/owc` on Linux and macOS so the desktop app and terminal agree ([decision 74](../decisions/074-one-data-folder.md)). Each network lives in its own folder under `<data>/networks/<name>/`. *(Decided)*
- `-n`, `--network <name>`: which network to act on (uses the network selected with `owc network use`, or `owc-main` when none is selected).

For a working local walkthrough, use [getting started](../getting-started.md). The [mock session](../mock-session.md) illustrates the planned network experience with invented output.

## Available commands and planned behaviour

The tables below describe the command design. The following commands work in the current implementation: `status`, `sql`, `crawl`, `peer start/run/stop`, local `peer offer`, `peer join --address … --network-id …`, `network list/use/create/show/edit`, and the `member` commands. Crawls and queries run locally; network membership does not yet make them distributed.

`stats`, `remove`, `peer add/list/leave`, `peer join --code` and remote control with `--peer` are accepted by the argument parser but return “not built yet”. Builds from `main` also support `network reliable`, `network restart` and `network create --shift-secs`; v0.1.0 does not. Help text lists some of these future commands, so appearing in `--help` does not establish availability.

Joining currently requires an explicit peer address and network id. It prepares an access request and starts the peer unless `--no-start` is given; it does not run the interactive setup shown in the mock session. There is no automatic main-network join or resource questionnaire. Approval is checked with `owc status`. The future default-main-network experience remains the choice in [decision 20](../decisions/020-main-network.md).

`network edit` currently accepts settings as one `key = value` per line, with names such as `honour_robots_txt` and `max_crawl_pages`; this is its own settings syntax, not a general TOML parser. Run `network show` to inspect the record and use the editor opened by `network edit` for the editable settings.

## Reads for the desktop app

These two commands read files on the computer where `owc` runs, even if the peer is stopped. Neither starts a peer nor changes the terminal’s selected network. The app runs the bundled `owc` locally or `"$HOME/.local/bin/owc"` over SSH. This is separate from `--peer` ([decision 78](../decisions/078-structured-network-and-diary-reads.md)).

`owc network list --json` returns the networks in name order. `controlProtocol` is the version supported by this executable, not necessarily by an already running peer. An empty `networks` array means none are configured. `state` describes the peer: `running` means its status matches the files, `stopped` means no listening socket, and `unresponsive` means the peer did not give a matching answer within two seconds. Without `--json` the usual list still marks the selected network.

```json
{"version":1,"controlProtocol":8,"networks":[{"name":"lab","networkId":"<network id>","peerId":"<peer id>","state":"stopped"}]}
```

`owc --network lab peer diary --json --limit 1` returns the newest complete entries first, across both diary files. The limit is 1 to 250 and defaults to 250. Each entry has an opaque `id` that follows it through rotation and `fields` containing the original diary object. Incomplete or malformed lines are skipped.

```json
{"version":1,"networkId":"<network id>","peerId":"<peer id>","entries":[{"id":"123:0","fields":{"time":"2026-12-12T01:00:00.000Z","what":"peer_started","peer":"<peer id>"}}]}
```

The placeholders stand for 64 hexadecimal digits. `networkId` is `null` for a local store that has not joined a network. Both commands write one JSON object to standard output on success. A read failure gives a nonzero exit status and a diagnostic on standard error. A failed command, incomplete reply or unsupported version is not an empty result.

## Daily commands

| Command | What it does |
|---|---|
| `owc status` | Shows the local peer’s network, identity, role, reach, connections, open lines, active crawls and offer. Builds from `main` also show [neighbours](../glossary.md#neighbour), announcement counts and a fingerprint for comparing announcement sets. The proposed network view adds other peers, work and storage totals, crawl requests, copy counts and capacity shortages. |
| `owc sql "…"` | Runs a read-only query (or `--file <path>`) and prints the rows, followed by a line with the row count and the time taken. |
| `owc crawl <pattern>` | Asks for one crawl of an address pattern. `--limit` caps the pages, `--from` names a starting page, and `--file` takes a file of up to 10,000 patterns, one per line, each with its own `--limit` or `--from` if wanted. A file with a line it cannot read is refused whole, naming the line. Currently, it asks the running peer over its control socket to crawl every pattern locally at once, streams every HTTP request, and prints a line for each pattern when its crawl ends (decisions 36 and 51). |
| `owc stats` | Planned. Shows the numbers a network watches about its connections, such as `owc stats --24h` for the last day, and where the line for reliable peers falls. |

## Peers (`owc peer`)

Commands that act on a single peer default to this machine's peer in the selected network, and will accept `--peer <id>` to target another of the member's peers once remote control exists.

| Command | What it does |
|---|---|
| `owc peer join` | Use `--address <addr> --network-id <id>` to request access. Include an optional `--note <text>` of up to 280 characters ([decision 55](../decisions/055-an-access-request-carries-a-note.md)). `--no-start` skips starting the peer. The interactive questions and `--code` option in the mock session are planned. |
| `owc peer add` | Planned. Shows a one-time code for adding another machine as one of the member's peers in this network. The code also carries this network's member key to the new machine. |
| `owc peer list` | Planned. Lists the member's peers in the selected network. |
| `owc peer start` | Starts this machine's peer for the selected network in the background and waits until its control socket is ready. |
| `owc peer run` | Runs this machine's peer for the selected network in the foreground, for service managers, containers and debugging, holding its store lock and listening on its control socket. |
| `owc peer stop` | Stops a running peer cleanly: cancels active crawls so they can carry on later, removes the control socket, and releases the store lock. Keeps membership and data intact. |
| `owc peer offer` | Changes what a peer offers, such as `--storage 500GB`, `--bandwidth 50GB/day`, `--cores 4` or `--memory 8GB`, and its site minimum, with `--asking-members <number>`. Sizes are in B, KB, MB, GB or TB, each a thousand of the one before. What is not given stays as it was, and with nothing given it shows the whole offer. Currently, the offer is kept in the peer's folder and `owc status` shows it, and a query may use half of the memory offered (decision 58). |
| `owc peer leave` | Planned. Leaves the network gracefully: tells the network, makes sure each part it holds has a copy on another willing peer, closes the router port if the program opened it, and stops. Where no other peer is willing to hold a part, it says so first, and that part leaves the network with the peer. The network's data stays behind in its own folder. |

## Networks (`owc network`)

| Command | What it does |
|---|---|
| `owc network list` | Lists the networks set up on this machine, marking the selected network and showing whether each network's local peer is running, unresponsive or stopped. |
| `owc network use <name>` | Selects an existing network on this machine for commands that omit `-n`. |
| `owc network create <name>` | Starts a new network of one, making you its first owner, and starts its peer automatically (`--no-start` skips starting it). `--shift-secs` sets how long a shift lasts, 6 hours unless given; it cannot be changed later. |
| `owc network show` | Prints the current network record. |
| `owc network reliable` | Prints the list of reliable peers in force: its restart number, shift number and fingerprint, whether it is fixed, how many of the shift's watchers' notes are in, how many peers are ranked, each reliable peer with its score, member, bandwidth and whether it is open, the shift's watchers, and the three librarians the list gives a shelf (`--shelf <name>`, the first shelf by default, which starts at the empty name). |
| `owc network restart` | Signs a new first list of reliable peers from the peers that answer, for when so many of them are lost at once that the list can no longer change (owners). |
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
| `owc remove` | Planned. Removes a capture, a page or a host: `--capture`, `--page` or `--host`, with an optional `--note`. `owc remove --lift <removal>` lifts an earlier removal. |

## Interface boundaries

- **No email and no accounts.** A newcomer learns of approval from `owc status`.
- **No way to flag or vote.** Only admins remove content.
- **No separate pause state.** Stopping a peer (`owc peer stop`) is reversible and leaves membership and data intact.
- **Nothing is attached to results.** Coverage, sources and removals are tables to query.
- **Windows is planned.** `install.sh` installs `owc` alone on macOS and Linux, and the desktop installers carry it beside the [desktop app](gui.md#installing-it). Windows waits for its local control transport (#84).
