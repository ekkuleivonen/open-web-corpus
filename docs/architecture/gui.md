---
topic: gui
summary: "The desktop app, and how it talks to a peer."
decisions: [51, 54, 55, 74, 75, 76]
---

# Desktop app

The desktop app uses the same [control socket](../decisions/054-the-desktop-app-is-a-control-client.md) as `owc`. The peer runs in a separate process.

## Working features and samples

In v0.1.0, SQL queries, table discovery and local peer status use the real control interface. The network switcher, membership and roles, crawl requests, other peers, access requests, content removals, members and network record use in-memory samples. Submitting or editing those samples does not change a running peer. This remains true where the corresponding CLI command already works.

The app uses the [default data folder](cli.md), which in v0.1.0 can differ from the terminal’s if `XDG_DATA_HOME` differs. A peer started with a separate `--data` folder, as in getting started, is not visible in the app.

## Screen design

**Query** discovers tables and columns through `SHOW TABLES` and `DESCRIBE`. It supports SQL completion, example queries, copying results and CSV export. Cancelling closes the connection to the peer. Zero rows describes the local corpus, not the web.

**Peers** shows this computer’s peer id, reach, connections, listening addresses and running crawls. In v0.1.0, run `owc peer start` in a terminal. In builds from `main`, **Start** runs the bundled command and refreshes status or reports the error. Closing the window leaves the peer running. Use `owc peer stop` to stop it.

The sample screens illustrate requesting crawls, inspecting other peers and managing access requests, content removals, members and network settings. The sample record uses TOML; the [CLI](cli.md) uses its own `key = value` syntax.

Screens in `desktop/src/features/` use `desktop/src/lib/control` for both sample and real calls.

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
| macOS `.dmg` | `Open Web Corpus.app/Contents/MacOS/owc` | No in v0.1.0. Optional in builds from `main`. |

Install a newer package to update the app and bundled command together. A separate `install.sh` copy in `~/.local/bin` may take precedence. Check `owc --version`.

On macOS with v0.1.0, use [the command-line installer](../getting-started.md#install-owc). With a build from `main`, move the app to Applications before choosing **Install owc Command…**. This links `/usr/local/bin/owc` to the bundled command. [Decision 76](../decisions/076-the-macos-app-links-owc-onto-path.md) covers permissions, replacement and refused locations.

## Remote control and mobile keys

A mobile app would need a way to control a peer on another machine. Neither is built. Should a phone hold the member key or a revocable key that controls only one peer? The distinction matters because nobody can revoke a stolen owner key. *(Open)*
