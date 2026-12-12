---
topic: gui
summary: "The desktop app, and how it talks to a peer."
decisions: [51, 54, 55, 74]
---

# Desktop app

The desktop app is a window for members who do not live in a terminal. It is a client of a running peer's control socket, like every `owc` command, and never runs a peer inside its own process. It may start one, by running `owc peer start`. *(Decided: see [decision 54](../decisions/054-the-desktop-app-is-a-control-client.md).)* It uses the same data folder as a terminal, so the app and `owc` commands always see the same peers. *(Decided: see [decision 74](../decisions/074-one-data-folder.md).)*

## What it does now

It is laid out like a desktop app rather than a web page. A sidebar holds the network switcher and the screens. Each screen fills the window: a list on the left, and the details of the selected row on the right. A status bar along the bottom shows whether this computer's peer is running, in which network, and what it is doing.

The network switcher lists sample networks for now. Choosing one does not change the network `owc` uses.

Three screens are for every member:

- **Query**, the first screen: a SQL editor that highlights SQL and completes table and column names, the rows a query returns with their count and time, and the tables the peer has, grouped as corpus, parsed and network, each with its columns and their types. The tables come from `SHOW TABLES` and `DESCRIBE`, asked of the peer like any query. Before the first query runs it offers a few starting queries. A running query can be cancelled: the app closes its connection to the peer, which stops the query. A result can be copied, or exported as a CSV file through a save dialog, and a selected row shows every value in full. A query that returns no rows says that zero rows describes the corpus, not the web, and offers to request a crawl.
- **Crawls**: the member's crawl requests with their state and progress. A new crawl request opens in a sheet (⌘N), and a crawl leads to a query of its site.
- **Peers**: this computer's peer with its real status: its peer id, whether it is an open peer, how many peers it is connected to, its running crawls and the addresses it listens on. Below it, the member's other peers. If no peer is running, it says to start one with `owc peer start`.

Admins and owners also see an **Admin** group of four screens:

- **Access requests**: the access requests waiting for approval, each with the request's note ([decision 55](../decisions/055-an-access-request-carries-a-note.md)).
- **Content removals**: every removal, and a way to remove a page, a host or a capture with an optional public note, the removal's note. The screen is called "Content removals" on purpose, to tell removals apart from removing a member. Elsewhere the documents say "removal".
- **Members**: an admin removes a member or makes one an admin. An owner also makes an admin an owner, takes the admin role away, and steps down.
- **Network record**: an owner edits the network record as text and publishes it as a new version after seeing the change, like `owc network edit`. Admins can read it. *(Open: the network record's file format is not settled. The sample is TOML.)*

That makes seven screens. The menu bar has Go, with ⌘1 to ⌘7 for the screens and ⌘R to refresh, and File, with New Crawl Request (⌘N). On Windows and Linux, Ctrl takes the place of ⌘. Rows have right-click menus, such as copying a peer id. The sidebar and the details panel can be dragged wider or narrower, the SQL editor taller or shorter, and every list's columns wider or narrower. Each keeps its size. On macOS the window has no title bar: the window buttons sit in the top of the sidebar.

The peer's status and the Query screen are real. Every other screen shows sample data, marked "Sample data" in the status bar, until its control command exists. *(Proposed)*

The screens are organised by feature in `desktop/src/features/`. Each feature has its screen and the hooks that load its data. Every call to the peer goes through `desktop/src/lib/control`, so a screen does not change when its sample data is replaced by a control command.

## How it is built

Tauri holds the window and calls `crates/control` from Rust. The screens are React and TypeScript, built with Vite, using shadcn/ui components. It lives in `desktop/`, outside the Cargo workspace. *(Decided)*

Beside those it uses Tailwind for styling, TanStack Router for moving between screens, TanStack Query for loading data from the peer, CodeMirror 6 for the editors, and Tauri's dialog plugin for saving files. *(Proposed)*

| Command | What it does |
|---|---|
| `make desktop-dev` | Builds `owc` as the sidecar and runs the desktop app, reloading the screens as they change and restarting it when its Rust changes |
| `make desktop-build` | Builds the release `owc` sidecar and an installer for the machine it runs on, carrying `owc` beside the app |
| `make desktop-lint` | Checks that `owc` and desktop versions match, builds the `owc` sidecar, type-checks and builds the screens, then checks the Rust formatting and runs clippy |

The logo is the letters OWC in one colour, drawn from Inter ExtraBold (SIL Open Font License) with tight spacing. `desktop/app-icon.svg` is the source of the desktop app's icons, which `npx tauri icon app-icon.svg` turns into the files in `src-tauri/icons/`, and `src/components/brand/owc-logo.tsx` draws it in the desktop app.

It needs Node.js beside Rust, and on Linux the WebKitGTK libraries that Tauri lists.

## Later

Each screen becomes real once its control command exists. Planned, each with an issue:

- A Start button when no peer is running, which runs `owc peer start` (#136).
- Putting the bundled `owc` on `PATH` from macOS installers and updating both together (#137; `make desktop-build` and release installers already bundle the matching `owc` sidecar).
- Changing what this computer's peer offers (#138).
- A view of the network itself (#139).
- Windows, which needs the local control transport (#84).

Named, not built: controlling a peer on another machine, and a mobile app, which would be a control client too and needs that first. Before a phone holds a member key, it is settled whether it holds the member key or a key that only reaches one peer and can be taken back, since a stolen owner key cannot be undone. *(Open)*
