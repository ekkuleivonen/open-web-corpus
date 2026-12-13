---
topic: cli
summary: "The commands a member types to run a peer, crawl and query."
decisions: [13, 36, 51, 74, 80]
---

# Command line

Ask for a crawl, inspect progress and query the result. An AI agent can use the same commands. One `owc` binary runs both the peer (`owc peer run`) and the short-lived commands that talk to it over its control socket ([decision 51](../decisions/051-peer-process-and-control.md)). The [desktop app](gui.md) uses the same socket.

**Planned.** A person should be able to ask the same question without knowing which computers hold the data. The [peer](networking.md) handles any exchanges over Iroh. A command should distinguish a refused request, a lost reply and a completed operation. Every member action should be possible at the command line.

Every command accepts two global flags:

- `--data <dir>`: where OWC keeps its data. The default is `~/.local/share/owc` on Linux and macOS, so the desktop app and the terminal agree ([decision 74](../decisions/074-one-data-folder.md)). Each network's peer lives in its own folder under `<data>/networks/<name>/`. *(Decided)*
- `-n`, `--network <name>`: which network's peer to act on (the one selected with `owc network use`, or `owc-main` when none is selected).

A network's name only names a local data folder for now. The [membership design](admin.md) does not add any working commands yet. For a working walkthrough, use [getting started](../getting-started.md).

## Daily commands

| Command | What it does |
|---|---|
| `owc status` | Shows the local peer and what it is doing, such as its active crawls. |
| `owc sql "…"` | Runs a read-only query (or `--file <path>`) and prints the rows, followed by a line with the row count and the time taken. |
| `owc crawl <pattern>` | Asks for one crawl of an address pattern. `--limit` caps the pages, `--from` names a starting page, and `--file` takes a file of up to 10,000 patterns, one per line, each with its own `--limit` or `--from` if wanted. A file with a line it cannot read is refused whole, naming the line. It asks the running peer over its control socket to crawl every pattern at once, streams every HTTP request, and prints a line for each pattern when its crawl ends (decisions 36 and 51). |

## Peers (`owc peer`)

| Command | What it does |
|---|---|
| `owc peer start` | Starts the peer of the selected network in the background and waits until its control socket is ready. |
| `owc peer run` | Runs the peer in the foreground, for service managers, containers and debugging, holding its store lock and listening on its control socket. |
| `owc peer diary --json [--limit N]` | Reads up to 250 recent entries, newest first, even when stopped ([decision 80](../decisions/080-structured-network-and-diary-reads.md)). |
| `owc peer stop` | Stops a running peer cleanly: cancels active crawls so they can carry on later, removes the control socket, and releases the store lock. Keeps its data intact. |

## Networks (`owc network`)

| Command | What it does |
|---|---|
| `owc network list [--json]` | With `--json`, returns folder names, peer ids and states for the desktop app. Without it, lists the networks set up on this machine, marking the selected one and showing whether each one's peer is running, unresponsive or stopped. |
| `owc network use <name>` | Selects a network on this machine for commands that omit `-n`. |
| `owc network create <name>` | Creates the folder and peer key of a new network's peer, and starts the peer (`--no-start` skips starting it). |

## Interface boundaries

- **No email and no accounts.**
- **No separate pause state.** Stopping a peer (`owc peer stop`) is reversible and leaves its data intact.
- **Nothing is attached to results.** Coverage and sources are tables to query.
- **Windows is planned.** `install.sh` installs `owc` alone on macOS and Linux, and the desktop installers carry it beside the [desktop app](gui.md#installing-it). Windows waits for its local control transport (#84).
