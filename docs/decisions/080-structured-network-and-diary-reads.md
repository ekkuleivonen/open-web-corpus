---
id: 80
title: "The command line lists peer folders and reads the diary as JSON"
status: decided
topics: [cli]
summary: "The desktop app runs the same read-only commands locally and over SSH, even to find a stopped peer."
---

# 80. The command line lists peer folders and reads the diary as JSON

A stopped peer has no control socket. Rather than parse terminal text or copy files over SSH, run `owc` on the computer holding the data. Both commands return one JSON object with `version: 1`. A read must not create a key or start a peer.

- `owc network list --json` gives the command’s `controlProtocol` and a `networks` array. Each entry has the folder `name`, `peerId` and `state` (`running`, `stopped` or `unresponsive`). An unanswered probe is not proof that a peer stopped.
- `owc peer diary --json [--limit N]` gives `peerId` and `entries`, newest first, from the two diary files. Each entry has an opaque `id` and the original `fields`. Read only complete entries. The limit is 1–250, default 250.

The app checks the format version and the diary’s peer id before showing results. The JSON version is separate from the control protocol version.
