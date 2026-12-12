---
id: 78
title: "Network lists and diary entries can be read as JSON"
status: decided
topics: [cli, gui]
summary: "The desktop app runs owc over SSH to list networks and read recent diary entries, even when the peer is stopped."
---

# 78. Network lists and diary entries can be read as JSON

A stopped peer has no control socket. Its network folder and [diary](../glossary.md#diary) still exist. For a [remote connection](079-local-and-remote-peers.md), the desktop app runs two read-only commands on the chosen computer. It never parses text meant for a person.

- `owc network list --json` lists configured networks by name, network id, peer id and peer state. A peer that does not answer is not necessarily stopped. The reply includes the control protocol version of the program that read the files, so the app can check an installation before starting a peer. Reading the list does not select a network.
- `owc --network <name> peer diary --json --limit <n>` reads the newest entries first across both diary files. It returns the network and peer ids with the entries. The limit is 1 to 250, default 250. Reading a stopped peer's diary does not open the workspace.

Each successful command writes one JSON object to standard output, including a format version. An empty list is a successful read. A failed read gives a nonzero exit status and a diagnostic on standard error. Reject incomplete or unsupported output. Never return private keys. These commands do not change the ordinary output of `owc network list` or share a diary with other peers.
