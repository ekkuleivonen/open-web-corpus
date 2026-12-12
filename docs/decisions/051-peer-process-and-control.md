---
id: 51
title: "The peer runs on its own, and commands talk to it"
status: decided
topics: [cli]
summary: "One owc binary plays two roles: owc peer run keeps one peer running per network under <data>/networks/<name>/, and short-lived commands (status, sql, crawl, stats, remove, peer, network, member) talk to the selected network's peer over a versioned control socket."
---

# 51. The peer runs on its own, and commands talk to it

`owc` is one headless program with two roles:

- **`owc peer run`** keeps one peer running for the selected network. It holds the lock on `<data>/networks/<name>/`, opens the store, keeps the shared fetcher and its per-site rate limits, and listens on that peer's [control socket](../glossary.md#control-socket).
- **Short-lived commands** connect to the selected network's control socket, send one command, and print what comes back. The [desktop app](054-the-desktop-app-is-a-control-client.md) uses the same control protocol.

**Networks on one machine.** A peer still belongs to one network (decision 3), and each network you join has its own member key (decision 37). One machine can run separate peers for different networks at the same time: each lives in its own folder under `<data>/networks/<name>/` and runs as its own OS process, so a storage failure or stop in one network never disturbs another. Every command acts on the network chosen with `owc network use <name>` (which requires an existing network folder, falling back to `owc-main` when none is selected, decision 20), and `-n` / `--network <name>` overrides it for one command.

**The command surface.** Daily corpus commands stay short at the top level (`owc status`, `owc sql`, `owc crawl`, `owc stats`, and `owc remove` for admins). Lifecycle and management commands live under three singular noun groups:

- **`owc peer`** (`start`, `stop`, `run`, `join`, `add`, `list`, [`diary`](078-structured-network-and-diary-reads.md), `offer`, `leave`): `owc peer start` starts the peer in the background and waits until its control socket is ready (`owc peer join` and `owc network create` start it automatically unless `--no-start` is passed), while `owc peer run` stays in the foreground for service managers, containers and debugging. Commands that act on one peer default to this machine's peer, with `--peer <id>` targeting another of your peers in the same network once remote control exists.
- **`owc network`**: `list`, `use`, `create`, `show`, `edit`.
- **`owc member`**: `requests`, `approve`, `remove`, `make-admin`, `remove-admin`, `make-owner`, `step-down`.

**The control socket.** On Unix, each network's socket sits at `<data>/networks/<name>/run/owc.sock`, inside a private `0700` directory, with `0600` permissions on the socket itself. Windows local transport is deferred. The peer acquires the store's lock before checking or removing a leftover socket from a crashed run, refuses any non-socket at that path, and removes the socket before releasing the store's lock on exit. If the socket path is longer than the operating system allows, the program fails with an error asking for a shorter `--data` path.

**The protocol.** Frames are length-prefixed CBOR maps with an explicit protocol version, stable command and response numbers, typed error codes, and a fixed maximum frame size checked before allocating. Unknown map keys and future error codes are tolerated within one protocol version. Different versions cannot talk. The desktop app can ask for status before sending its one command on the same stream, so a change of peer cannot come between the check and the command ([decision 77](077-local-and-remote-peers.md)). A query's answer keeps the types of its values: each is null, an integer, a float, a boolean or text, as CBOR has them, and a value of any other type, such as a timestamp, comes as text. A value made of other values, such as a map or an array, comes as JSON text, such as `{"example.org":2}` or `[]`. An answer comes as one or more frames, each with the column names and as many rows as fit inside the target frame size, then a frame that says the answer is complete, so a client can tell a whole answer from a cut-off one. A single row larger than the target still goes in a frame of its own up to the maximum frame size; only a row, or a list of column names, too large for one frame is refused. A client keeps its connection open until the answer arrives, and cancels a query by closing it: the peer then stops the query, finishing only the segments it is already reading. Closing only the sending side counts as closing. Unlike a crawl's progress, an answer waits for its reader however slowly it reads, since the reader can always cancel.

**Parallel crawls.** The running peer handles crawls of different sites in parallel over one shared fetcher and one store. One crawl request on the control socket carries one or more patterns, so a whole `owc crawl --file` is one request: the peer checks every pattern before it starts any, starts them all at once, and reports each when it ends. A crawl's progress lines stream over the control socket without blocking the crawl; if a reader falls behind or disconnects, the peer drops that subscriber and keeps crawling.

**Stopping, leaving and storage failures.**

- **`owc peer stop`** stops the peer cleanly: it cancels any running crawls without marking them finished, waits for them to stop, removes the control socket, releases the store lock, and only then confirms the stop so a fresh `owc peer run` can start right away. Interrupted crawls carry on when requested again ([decision 36](036-how-a-crawl-runs.md)). There is no separate paused state: stopping a peer is like closing a laptop lid, keeping its keys, membership and data intact.
- **`owc peer leave`** leaves a network gracefully, handing off parts and closing router ports.
- **If a store write fails**, the store marks itself broken until opened again. The peer reports a storage failure to the caller, cleans up its socket, and exits with an error rather than staying up unable to write. Invalid commands fail without stopping the peer.
