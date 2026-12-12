---
topic: gui
summary: "The desktop app, and how it talks to a peer."
decisions: [51, 54, 55, 74, 75, 76]
---

# Desktop app

The desktop app is a window for members who do not live in a terminal. It is a client of a running peer's control socket, like every `owc` command, and never runs a peer inside its own process. It may start one, by running the `owc` it carries with `owc peer start`. *(Decided: see [decision 54](../decisions/054-the-desktop-app-is-a-control-client.md).)* It uses the same data folder as a terminal, so the app and `owc` commands always see the same peers. *(Decided: see [decision 74](../decisions/074-one-data-folder.md).)*

## Working features and samples

Only SQL queries, table discovery, this computer’s peer status and starting its peer call the real control interface. The network switcher, membership and roles, crawl requests, other peers, access requests, content removals, members and network record use in-memory samples. Submitting or editing those samples does not change a running peer. This remains true where the corresponding CLI command already works.

The app always uses the default data folder. A peer started with a separate `--data` folder, as in getting started, is not visible in the app.

## Screen design

It is laid out like a desktop app rather than a web page. A sidebar holds the network switcher and the screens. Each screen fills the window: a list on the left, and the details of the selected row on the right. A status bar along the bottom shows whether this computer's peer is running, in which network, and what it is doing.

The network switcher lists sample networks for now. Choosing one does not change the network `owc` uses.

Three screens are for every member:

- **Query**, the first screen: a SQL editor that highlights SQL and completes table and column names, the rows a query returns with their count and time, and the tables the peer has, grouped as corpus, parsed and network, each with its columns and their types. The tables come from `SHOW TABLES` and `DESCRIBE`, asked of the peer like any query. Before the first query runs it offers a few starting queries. A running query can be cancelled: the app closes its connection to the peer, which stops the query. A result can be copied, or exported as a CSV file through a save dialog, and a selected row shows every value in full. A query that returns no rows says that zero rows describes the corpus, not the web, and offers to request a crawl.
- **Crawls**: the member's crawl requests with their state and progress. A new crawl request opens in a sheet (⌘N), and a crawl leads to a query of its site.
- **Peers**: this computer's peer with its real status: its peer id, whether it is an open peer, how many peers it is connected to, its running crawls and the addresses it listens on. Below it, the member's other peers. If no peer is running for the selected network, a Start button runs `owc peer start` for that network and data folder, with the `owc` the app carries ([installing it](#installing-it)). The peer runs in a process of its own, as when started from a terminal, and keeps running when the window closes. While it starts the button says so, and once `owc peer start` returns the app asks the peer for its status as it always does. If `owc peer start` fails, the app shows what it said. There is no Stop button: `owc peer stop` stops the peer.

Admins and owners also see an **Admin** group of four screens:

- **Access requests**: the access requests waiting for approval, each with the request's note ([decision 55](../decisions/055-an-access-request-carries-a-note.md)).
- **Content removals**: every removal, and a way to remove a page, a host or a capture with an optional public note, the removal's note. The screen is called "Content removals" on purpose, to tell removals apart from removing a member. Elsewhere the documents say "removal".
- **Members**: an admin removes a member or makes one an admin. An owner also makes an admin an owner, takes the admin role away, and steps down.
- **Network record**: an owner edits the network record as text and publishes it as a new version after seeing the change, like `owc network edit`. Admins can read it. The screen’s sample is TOML; the working CLI uses its own `key = value` settings text, not a general TOML parser.

That makes seven screens. The menu bar has Go, with ⌘1 to ⌘7 for the screens and ⌘R to refresh, and File, with New Crawl Request (⌘N). On macOS the app's own menu also has **Install owc Command…**. On Windows and Linux, Ctrl takes the place of ⌘. Rows have right-click menus, such as copying a peer id. The sidebar and the details panel can be dragged wider or narrower, the SQL editor taller or shorter, and every list's columns wider or narrower. Each keeps its size. On macOS the window has no title bar: the window buttons sit in the top of the sidebar.

The peer's status and the Query screen are real. Every other screen shows sample data, marked "Sample data" in the status bar, until it is connected to the control interface.

The screens are organised by feature in `desktop/src/features/`. Each feature has its screen and the hooks that load its data. Every call to the peer goes through `desktop/src/lib/control`, so a screen does not change when its sample data is replaced by a control command.

## How it is built

Tauri holds the window and calls `crates/control` from Rust. The screens are React and TypeScript, built with Vite, using shadcn/ui components. It lives in `desktop/`, outside the Cargo workspace. *(Decided)*

Beside those it uses Tailwind for styling, TanStack Router for moving between screens, TanStack Query for loading data from the peer, CodeMirror 6 for the editors, and Tauri's dialog plugin for saving files. *(Proposed)*

| Command | What it does |
|---|---|
| `make desktop-dev` | Builds `owc` and runs the desktop app with it, reloading the screens as they change and restarting it when its Rust changes |
| `make desktop-build` | Builds the release `owc` and an installer for the machine it runs on, carrying that `owc` beside the app |
| `make desktop-lint` | Checks that `owc` and desktop versions match, builds `owc`, type-checks and builds the screens, then checks the Rust formatting, runs clippy, and runs the Rust tests, one of which starts a peer with the `owc` the app carries |

The logo is the letters OWC in one colour, drawn from Inter ExtraBold (SIL Open Font License) with tight spacing. `desktop/app-icon.svg` is the source of the desktop app's icons, which `npx tauri icon app-icon.svg` turns into the files in `src-tauri/icons/`, and `src/components/brand/owc-logo.tsx` draws it in the desktop app.

It needs Node.js beside Rust, and on Linux the WebKitGTK libraries that Tauri lists.

## Installing it

Every installer carries the `owc` built in the same run as the app, with the same version, so the app and `owc` cannot come from different builds. *(Decided: see [decision 75](../decisions/075-the-app-and-owc-come-from-one-build.md).)* A release builds `owc` once for each system, and the same file goes into the `owc` archive that `install.sh` downloads and into the desktop installers. The release stops if an installer does not carry that `owc` where the table below says, or if it does not report the release's version.

| Installer | Where `owc` goes | On `PATH` |
|---|---|---|
| Linux `.deb` | `/usr/bin/owc`, beside `/usr/bin/owc-desktop` | Yes |
| Linux AppImage | Inside the one AppImage file | No. The AppImage is run, not installed. Use the `.deb` or `install.sh` for `owc` on `PATH`. |
| macOS `.dmg` | `Open Web Corpus.app/Contents/MacOS/owc` | When the member chooses **Install owc Command…** in the app's menu |

There is no updater. Updating means installing a newer installer, which replaces the app and its `owc` together: a newer `.deb` replaces both files, and a newer app on macOS or a newer AppImage carries its own `owc`. Nothing updates one without the other. *(Proposed)*

Two copies can still drift apart when a member also runs `install.sh`, which puts its own `owc` in `~/.local/bin`, usually ahead of `/usr/bin` on `PATH`. `owc --version` shows which one runs. This is named, not solved.

On macOS, **Install owc Command…** in the app's own menu links `/usr/local/bin/owc` to the `owc` inside the app, after the macOS admin password prompt. Because it is a link, updating the app updates the command. Running it again replaces the app's own link; anything else at that path is replaced only after the member agrees. It refuses while the app runs from anywhere under `/Volumes`, which holds its disk image and any other disk, or from a copy macOS has moved aside. It is not shown on Linux, where the `.deb` does the same. *(Decided: see [decision 76](../decisions/076-the-macos-app-links-owc-onto-path.md).)*

## Later

Connecting the sample screens to the control interface remains work even where a CLI command exists. Further work includes:

- Changing what this computer's peer offers (#138).
- A view of the network itself (#139).
- Windows, which needs the local control transport (#84).

Named, not built: controlling a peer on another machine, and a mobile app, which would be a control client too and needs that first. Before a phone holds a member key, it is settled whether it holds the member key or a key that only reaches one peer and can be taken back, since a stolen owner key cannot be undone. *(Open)*
