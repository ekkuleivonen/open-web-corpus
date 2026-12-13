---
topic: gui
summary: "The desktop app, and how it talks to a peer."
decisions: [51, 54, 74, 75, 76, 79, 80]
---

# Desktop app

The desktop app uses the same [control socket](../decisions/054-the-desktop-app-is-a-control-client.md) as `owc`. The peer runs in a separate process.

## What it does

In builds from `main`, choose **This computer** or **Remote computer via SSH**. A saved connection identifies one standalone peer. The folder name is what the command line calls a network. Two peers with the same folder name on different computers do not share data. For example, closing the connection to a remote peer does not bring its captures home. The planned [exchange between peers](networking.md) would let you keep a copy and query it on your own computer. Iroh connects the peers, not the app to a peer.

## Start page and workspace

The start page lists saved connections. Find a peer, check its id and save the connection. If it is stopped, choose **Start peer**. The workspace opens only when that peer answers. If it stops answering, the app returns to the start page. Switching connections leaves the previous peer running and clears its results. The app does not change the terminal’s selection ([decision 79](../decisions/079-local-and-remote-peers.md)).

- **Query** runs read-only SQL against this peer’s data. Cancelling closes the query stream. Results can be copied or exported as CSV.
- **Crawls** requests a crawl and lists completed requests from this connection, not a permanent history.
- **Peer** shows the peer id and active crawl count. Stop and restart require confirmation. Restart stops the peer and then starts it again.
- **Diary** shows the newest 250 entries from the selected peer ([decision 80](../decisions/080-structured-network-and-diary-reads.md)).

On macOS, closing the window keeps the app in the menu bar. Its status describes the selected connection only. Open the window, switch saved connections, disconnect or quit there. None of those actions stops a peer.

## Remote control

First connect in Terminal and verify the computer’s identity. The app needs an SSH alias or `user@computer`, non-interactive login and Unix socket forwarding. No local peer is needed. The remote command lives at `~/.local/bin/owc`. Choose another absolute data folder for discovery if needed. Local discovery uses the default folder only.

On Linux with glibc (x86-64 or ARM64), setup can install the matching release and create a stopped peer in the default data folder. The app checks the archive against `SHA256SUMS.txt` and verifies compatibility before use. A development build may have no matching published binary. In that case install `owc` from the same source on the remote computer first.

An update affects every peer using that installation. Review the list before applying it. The app checks the replacement before stopping peers and restarts only those previously running. Use manual updates for custom data folders or if the installed command cannot list peers safely. After an interrupted change, check the actual state before trying again.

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
