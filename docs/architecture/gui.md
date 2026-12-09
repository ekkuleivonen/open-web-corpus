---
topic: gui
summary: "The desktop app, and how it talks to a peer."
decisions: [51, 54]
---

# Desktop app

The desktop app is a window for members who do not live in a terminal. It is a client of a running peer's control socket, like every `owc` command, and never runs a peer itself. *(Decided: see [decision 54](../decisions/054-the-desktop-app-is-a-control-client.md).)*

## What it does now

It shows the status of the selected network's peer: its peer id, whether it is an open peer, how many peers it is connected to, its running crawls and the addresses it listens on. If no peer is running, it says to start one with `owc peer start`.

## How it is built

Tauri holds the window and calls `crates/control` from Rust. The screens are React and TypeScript, built with Vite, using shadcn/ui components. It lives in `desktop/`, outside the Cargo workspace. *(Decided)*

| Command | What it does |
|---|---|
| `make desktop-dev` | Runs the app, reloading the screens as they change and restarting it when its Rust changes |
| `make desktop-build` | Builds an installer for the machine it runs on |
| `make desktop-lint` | Type-checks and builds the screens, then checks the Rust formatting and runs clippy |

It needs Node.js beside Rust, and on Linux the WebKitGTK libraries that Tauri lists.

## Later

What it should show next, and in what order, is open: the SQL workbench, crawls and their progress, choosing a network, a member's peers and what each offers, and the admin's screens. So are installers that bundle `owc`, starting a peer from the app, Windows, and a mobile app that controls a member's peers from afar. They are discussed in [#80](https://github.com/ekkuleivonen/open-web-corpus/discussions/80). *(Open)*
