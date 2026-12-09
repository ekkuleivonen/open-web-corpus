---
topic: gui
summary: "The desktop app, and how it talks to a peer."
decisions: [51, 54]
---

# Desktop app

The desktop app is a window for members who do not live in a terminal. It is a client of a running peer's control socket, like every `owc` command, and never runs a peer itself. *(Decided: see [decision 54](../decisions/054-the-desktop-app-is-a-control-client.md).)*

## What it does now

It is laid out like a desktop app rather than a web page. A sidebar holds the network and four screens. Each screen fills the window: a list on the left, and the details of the selected row on the right. A status bar along the bottom shows whether this computer's peer is running, in which network, and what it is doing.

- **Query**, the first screen: a SQL editor, the rows it returns with their count and time, and the tables grouped as corpus, parsed and network, each with its columns. Before a query runs it offers a few starting queries. A result can be copied or exported as CSV, and a selected row shows every value in full. A query that returns no rows says that zero rows describes the corpus, not the web, and offers to request a crawl.
- **Crawls**: the member's crawl requests with their state and progress. A new crawl request opens in a sheet, and a crawl's details lead to a query of its site.
- **Peers**: the member's peers. This computer's row shows its real status: its peer id, whether it is an open peer, how many peers it is connected to, its running crawls and the addresses it listens on. If no peer is running, it says to start one with `owc peer start`.
- **Admin**, a group shown only to admins and owners, with three screens: **Access requests** to approve, each with the newcomer's note, **Content removals**, where an admin sees every removal and removes a page, a host or a capture with an optional public note, and **Members**, where an admin removes a member or makes one an admin, and an owner also makes an admin an owner, takes the admin role away, or steps down. And **Network record**, where an owner edits the network record as text and publishes it as a new version after seeing the change, like `owc network edit`. Admins can read it. Its file format is not settled; the sample is TOML.

The menu bar has Go (⌘1 to ⌘7 for the screens, ⌘R to refresh) and File, New Crawl Request (⌘N). Rows have right-click menus, such as copying a peer id. The sidebar and the details panel can be dragged wider or narrower, the SQL editor taller or shorter, and every list's columns wider or narrower. Each keeps its size. On macOS the window has no title bar: the window buttons sit in the top of the sidebar.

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
