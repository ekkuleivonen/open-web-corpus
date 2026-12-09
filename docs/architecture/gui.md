---
topic: gui
summary: "The desktop app, and how it talks to a peer."
decisions: [51, 54]
---

# Desktop app

The desktop app is a window for members who do not live in a terminal. It is a client of a running peer's control socket, like every `owc` command, and never runs a peer itself. *(Decided: see [decision 54](../decisions/054-the-desktop-app-is-a-control-client.md).)*

## What it does now

A sidebar holds the network, four screens, and whether this computer's peer is running:

- **Query**, the first screen: a SQL editor, the rows it returns with their count and time, and the tables with their columns.
- **Crawls**: a form to request a crawl of an address pattern, and the member's crawl requests with their state.
- **Peers**: the status of the selected network's peer (its peer id, whether it is an open peer, how many peers it is connected to, its running crawls and the addresses it listens on), and the member's other peers. If no peer is running, it says to start one with `owc peer start`.
- **Admin**, shown only to admins and owners: access requests to approve, and removals.

Only the peer's status is real. Every other screen shows sample data, marked so, until its control command exists. *(Proposed)*

The screens are organised by feature in `desktop/src/features/`. Each feature has its screen and the hooks that load its data. Every call to the peer goes through `desktop/src/lib/control`, so a screen does not change when its sample data is replaced by a control command.

## How it is built

Tauri holds the window and calls `crates/control` from Rust. The screens are React and TypeScript, built with Vite, using shadcn/ui components. It lives in `desktop/`, outside the Cargo workspace. *(Decided)*

| Command | What it does |
|---|---|
| `make desktop-dev` | Runs the app, reloading the screens as they change and restarting it when its Rust changes |
| `make desktop-build` | Builds an installer for the machine it runs on |
| `make desktop-lint` | Type-checks and builds the screens, then checks the Rust formatting and runs clippy |

The logo is the letters OWC in one colour, drawn from Inter ExtraBold (SIL Open Font License) with tight spacing. `desktop/app-icon.svg` is the source of the app icons, which `npx tauri icon app-icon.svg` turns into the files in `src-tauri/icons/`, and `src/components/brand/owc-logo.tsx` draws it in the app.

It needs Node.js beside Rust, and on Linux the WebKitGTK libraries that Tauri lists.

## Later

What it should show next, and in what order, is open: the SQL workbench, crawls and their progress, choosing a network, a member's peers and what each offers, and the admin's screens. So are installers that bundle `owc`, starting a peer from the app, Windows, and a mobile app that controls a member's peers from afar. They are discussed in [#80](https://github.com/ekkuleivonen/open-web-corpus/discussions/80). *(Open)*
