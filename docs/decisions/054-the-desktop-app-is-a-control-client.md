---
id: 54
title: "The desktop app is a control client"
status: decided
topics: [gui]
summary: "The desktop app talks to a running peer over its control socket, like any owc command, and never runs a peer inside its own process; it may start one, by running the `owc` it carries with `owc peer start`. It is built with Tauri, Vite, React and shadcn/ui in desktop/, outside the Cargo workspace."
---

# 54. The desktop app is a control client

The [desktop app](../glossary.md#desktop-app) is one more client of a peer's [control socket](../glossary.md#control-socket) (decision 51). It finds the selected network's peer the same way `owc` commands do, sends commands, and shows what comes back. It never runs a peer inside its own process, so closing its window never stops a peer from crawling or answering queries. If no peer is running, its Start button runs `owc peer start` with the `owc` its installer carries, so the peer runs in a process of its own, exactly as when started from a terminal.

**Built with.** [Tauri](https://tauri.app) holds the window and calls Rust, which uses `crates/control` directly. The window itself is built with [Vite](https://vite.dev), React and TypeScript, with [shadcn/ui](https://ui.shadcn.com) components so every screen looks the same. Tauri gives installers for macOS, Windows and Linux, and bundling `owc` beside the desktop app, without building that ourselves.

**Where it lives.** In `desktop/`, outside the Cargo workspace, so `make test` and `make lint` need no window, browser or Node toolchain. `make desktop-dev` runs it with hot reload, `make desktop-build` builds an installer, and `make desktop-lint` checks it. CI checks it on macOS when `desktop/` or `crates/control` changes.

**The rules for finding a network live in `crates/control`.** Where the data folder is, which network is selected, and where its folder is are shared by `owc` and the desktop app, so both resolve the same selection in the same data folder.

**Platform and control scope.** Local control uses Unix sockets on macOS and Linux. Windows transport remains open (issue #84). Every installer carries the `owc` of the same build: the Linux `.deb` puts it on `PATH`, and the macOS app does when the member asks ([decision 76](076-the-macos-app-links-owc-onto-path.md)); the app does not yet control another machine's peer. A mobile app would be a control client too, and needs remote control first.
