---
topic: gui
summary: "The desktop app, and how it talks to a peer."
decisions: [51, 54, 55, 65, 74, 75, 76, 78, 79]
---

# Desktop app

The desktop app is a window for members who do not live in a terminal. It is a client of a running peer's control socket, like every `owc` command, and never runs a peer inside its own process. It may start one, by running the `owc` it carries with `owc peer start`. *(Decided: see [decision 54](../decisions/054-the-desktop-app-is-a-control-client.md).)* For a local peer it uses the same data folder as a terminal, so the app and `owc` commands always see the same peers. *(Decided: see [decision 74](../decisions/074-one-data-folder.md).)*

## Working features and samples

On the start page choose **This computer** or **Remote computer via SSH**, then choose a network. Check the computer, network id and peer id before choosing **Save and connect**. A local store that has not joined a network has only a peer id. The list of saved connections stays available even when the chosen peer cannot answer. Editing or forgetting a connection changes only the app’s settings, not the peer’s files or the terminal’s selected network.

For a **first peer** in a network, choose **Remote computer via SSH**, enter an existing SSH login and leave the data folder blank. Choose **Set up my first peer in a network**. This is for a new member, not for adding a computer to an existing membership. Use **Find networks** for peers already on that computer.

The app checks the SSH login, Linux architecture (x86-64 or ARM64 with glibc), permissions, free space, available memory and cores. Review the destination, network name and id, peer address, optional note for admins and resource offer. Fetches use the remote computer’s address. The offer is not a hard limit. Nothing is installed until confirmation.

Setup reuses a compatible `~/.local/bin/owc`. If missing, the remote computer downloads the app’s release with `curl` or `wget` and checks the archive against `SHA256SUMS.txt` before extraction. It checks the executable’s control protocol using `network list --json` before installing it. No administrator privileges, automatic replacement or start at boot. The Linux release must support the same control protocol as the app.

The remote computer prepares the signed request with `peer join --no-start` under `~/.local/share/owc/.first-peer`, saves the offer and moves the stopped peer into its network folder without replacing another peer. Only one setup can be in progress there. If interrupted, check **Find networks** first. If the peer is not listed, repeat setup with the same network id. A prepared request keeps its keys, address and note. Check both ids, **Save and connect**, then **Start peer** to send the request. The member key stays on the remote computer.

To **Update remote owc**, enter the SSH login and leave the data folder blank, or choose the update from an incompatible saved connection. No control connection from the app is needed. Check the account, path, versions, control protocols and every network before confirming. The app cannot discover arbitrary data folders. If any other folder uses this executable, or the installed `owc` cannot list all peers and their states with `network list --json`, update manually instead. Check each folder with the old `owc`, note the running peers and their ids, stop those peers, install the matching release and restart only those peers.

The app stages the release beside `~/.local/bin/owc`, checks SHA-256, version, protocol and ids, then checks the original list again. The old `owc` stops the running peers. The app replaces only the executable, restarts those peers and checks the release, ids and states after each start. An interruption may leave some peers stopped. The app checks the installation again over SSH without repeating the change. If that check fails, choose **Check again**. Compare the result with the original list before starting any stopped peer.

The workspace and its shortcuts stay closed until the peer answers and its ids match. If either id changes, check both again before replacing the saved connection. **Waiting for approval** means an admin has not yet approved the access request. An approved peer with no neighbours can still open the workspace.

For a stopped peer, **Start peer** checks both saved ids against the network folder and runs `owc peer start` with the chosen network and data folder. The app uses its bundled `owc` locally and `~/.local/bin/owc` over SSH. Starting the peer from a terminal works too. If SSH fails, the peer’s state is unknown. The app never starts a local peer instead.

In **Peers**, select the connected peer and confirm **Stop peer** or **Restart peer**. Both interrupt its crawls and queries. Stop disconnects the app and returns to the start page. Restart waits for the peer to confirm shutdown before starting it again. The workspace opens only after the peer answers with both saved ids. If a reply is lost, choose **Check peer state**. The app does not repeat the action.

The sidebar shows the chosen computer and network. Use its menu to switch saved connections or **Disconnect** to return to the start page. Disconnecting or closing the window leaves the peer running. The status bar shows the app’s connection separately from what the peer is doing.

Four screens are for every member:

- **Query**, the first screen: a SQL editor that highlights SQL and completes table and column names, the rows a query returns with their count and time, and the tables the peer has, grouped as corpus, parsed and network, each with its columns and their types. The tables come from `SHOW TABLES` and `DESCRIBE`, asked of the peer like any query. Before the first query runs it offers a few starting queries. A running query can be cancelled: the app closes its connection to the peer, which stops the query. A result can be copied, or exported as a CSV file through a save dialog, and a selected row shows every value in full. A query that returns no rows says that zero rows describes the corpus, not the web, and offers to request a crawl.
- **Crawls**: completed requests made through this connection, not the peer’s full history. The connected peer fetches pages using its own network address. Closing the sheet does not stop it. A new crawl request opens in a sheet (⌘N), and a crawl leads to a query of its site.
- **Peers**: the chosen peer with its real status: its peer id, whether it is an open peer, how many peers it is connected to, its running crawls and the addresses it listens on. Below it, the member's other peers.
- **Diary** (⌘8): what the chosen peer saw, newest first. The app checks the running peer’s identity, then reads up to 250 entries from its two [diary](peers.md) files through the [JSON command](cli.md#reads-for-the-desktop-app). Both ids in the reply must match the saved connection. Switching computers or disconnecting clears the entries and stops the old checks. The screen refreshes every three seconds. **Pause** stops automatic checks; **Refresh** reads once even while paused. Filter by any field, select an entry for details or right-click to copy it. No query is written in the diary and no other peer's diary is fetched ([decision 65](../decisions/065-what-is-written-down.md)).

Four more screens are for admins and owners:

- **Access requests**: the access requests waiting for approval, each with the request's note ([decision 55](../decisions/055-an-access-request-carries-a-note.md)).
- **Content removals**: every removal, and a way to remove a page, a host or a capture with an optional public note, the removal's note. The screen is called "Content removals" on purpose, to tell removals apart from removing a member. Elsewhere the documents say "removal".
- **Members**: the owners and admins, read from the network record. An admin removes a member. An owner can also make an admin an owner or take the admin role away. An owner can step down only if another owner remains. Members without a role are listed once the `members` table exists, and an admin can then make one an admin.
- **Network record**: an owner edits the network record's settings as text, in the same `key = value` lines that `owc network edit` opens, and publishes them as a new version after seeing the change. Admins can read it. If another version was published while the owner edited, publishing is refused, and they make the change again on top of it.

That makes eight screens. The menu bar has Go, with ⌘1 to ⌘8 for the screens and ⌘R to refresh, and File, with New Crawl Request (⌘N). On macOS the app's own menu also has **Install owc Command…**. On Windows and Linux, Ctrl takes the place of ⌘. Rows have right-click menus, such as copying a peer id. The sidebar and the details panel can be dragged wider or narrower, the SQL editor taller or shorter, and every list's columns wider or narrower. Each keeps its size. On macOS the window has no title bar: the window buttons sit in the top of the sidebar.

The peer's status, the network switcher, the member's role, and the Query, Crawls, Diary, Access requests, Members and Network record screens are real. Content removals and the member's other peers show sample data, marked "Sample data" in the status bar, until the `removals` table and a way to list a member's peers exist. *(Proposed)*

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
| macOS `.dmg` | `Open Web Corpus.app/Contents/MacOS/owc` | No in v0.1.0. Optional in builds from `main`. |

There is no updater for the desktop app itself. Updating means installing a newer installer, which replaces the app and its `owc` together: a newer `.deb` replaces both files, and a newer app on macOS or a newer AppImage carries its own `owc`. Nothing updates one without the other. *(Proposed)*

On macOS with v0.1.0, use [the command-line installer](../getting-started.md#install-owc). With a build from `main`, move the app to Applications before choosing **Install owc Command…**. This links `/usr/local/bin/owc` to the bundled command. [Decision 76](../decisions/076-the-macos-app-links-owc-onto-path.md) covers permissions, replacement and refused locations.

On macOS, **Install owc Command…** in the app's own menu links `/usr/local/bin/owc` to the `owc` inside the app, after the macOS admin password prompt. Because it is a link, updating the app updates the command. Running it again replaces the app's own link; anything else at that path is replaced only after the member agrees. It refuses while the app runs from its disk image. It is not shown on Linux, where the `.deb` does the same. *(Decided: see [decision 76](../decisions/076-the-macos-app-links-owc-onto-path.md).)*

## Local or remote

The chooser calls `discover` with an SSH alias and optional absolute data folder, or neither for this computer. Discovery needs no active connection and never opens the workspace. A remote read runs `"$HOME/.local/bin/owc"` through a separate SSH command. A failed read is not an empty list. The app saves confirmed connections in `connections.json` in its private configuration folder, separate from the peer’s data. The system SSH client uses the member’s configuration and agent. Set up the alias, verify the computer’s key and make sure `ssh -oBatchMode=yes -oStrictHostKeyChecking=yes ALIAS true` works first. The app never asks for or saves a password.

Each selection has a number. The window sends it with workspace commands so even a delayed command cannot run on the next selection. Control protocol 8 allows one status check followed by one command on the same stream. A switch closes outstanding streams. A lost reply to a change means the outcome is unknown: check before repeating it. If the peer speaks an older protocol, update `owc` on that computer and restart the peer. If it speaks a newer one, update the app.

### macOS menu bar

On macOS, closing the window hides it. Choose **Open Window** under the OWC menu bar icon or click the Dock icon to bring back the same window. With no saved connections the app opens on the start page. Under **Connect to**, choose a saved computer and network. Only a connection whose peer has answered with both saved ids gets a check mark. The window and menu share one selection. If SSH fails, the menu says **Disconnected**, not that the peer stopped. The app keeps checking only the selected connection while hidden and checks its ids again after reconnecting. **Disconnect** clears that selection. **Quit Open Web Corpus** releases the connection but remembers the selection for next time. Neither stops a peer. Only the window can start, stop, restart, install or update a peer. See [decision 79](../decisions/079-local-and-remote-peers.md) and [issue #187](https://github.com/ekkuleivonen/open-web-corpus/issues/187).

### Checking the SSH transport

[Issue #180](https://github.com/ekkuleivonen/open-web-corpus/issues/180) tests the Rust control client, not the window. On a Mac with Rust, Python 3, OpenSSH and Docker, run from the repository root with the default Cargo target directory:

```sh
cargo build --locked -p owc-control --example ssh_proof
docker build -q -t owc-world testworld/image
docker build -q -t owc-ssh-proof:180 -f testworld/image/ssh.Dockerfile testworld/image
version=$(awk -F'"' '/^channel/ {print $2}' rust-toolchain.toml)
docker run --rm -v "$PWD:/repo:ro" -w /repo \
  -v owc-world-cargo:/usr/local/cargo/registry -v owc-world-target:/target \
  -e CARGO_TARGET_DIR=/target -e RUSTUP_TOOLCHAIN="$version" \
  "rust:$version-slim-trixie" cargo build --locked --bin owc --example ssh_proof
python3 -m testworld.ssh_proof
```

The [check](../../testworld/ssh_proof.py) starts a Linux container with no external network or published ports. Docker carries the SSH connection to `sshd -i` instead of opening a TCP port. The check pins the disposable computer's SSH key and uses a temporary login key, not the member's SSH configuration. The [Rust example](../../crates/control/examples/ssh_proof.rs) runs with an empty OWC home on the Mac. Only Linux creates a network, peer or member key.

The check asks for the remote home directory over SSH. For `proof` the destination is `$HOME/.local/share/owc/networks/proof/run/owc.sock` on Linux. The remote login must be able to open that socket, and SSH must permit local Unix socket forwarding (`AllowStreamLocalForwarding local` or `yes`, with no overriding restriction). The client uses `ssh -NT -o ExitOnForwardFailure=yes -o StreamLocalBindMask=0177 -L <local-socket>:<absolute-remote-socket> <computer>`. No public control port is needed.

Expected results:

- The example relay over standard input and output and the forwarded socket both return the network and peer ids printed at creation. Only the example implements the relay.
- Forwarding returns 1,024 ordered rows in several frames and a completion frame. The check compares every value.
- After the first rows of a larger query, the check observes a connected peer socket in Linux's `/proc/net/unix`. Cancelling drops the query while the Mac client stays alive. The connected socket disappears within ten seconds and status still works over the same SSH connection.
- Killing SSH during another answer produces an error, not partial success. The connected socket disappears and a new forward reaches the same peer.
- Linux approves a disposable member. The Mac makes that member an admin over the forward. After disconnect, `owc --network proof network show` on Linux independently confirms the admin id and `owc --network proof status` confirms the original peer is still running.

The check reaps its SSH processes, removes its temporary directory and keys, and deletes the container and its networks on exit. The build images and shared test-world Cargo volumes are cached. To discard only the extra image, run `docker image rm owc-ssh-proof:180`. This checks a broken SSH process, not how long an idle connection takes to notice a network outage.

## Later

Each screen becomes real once its control command exists. Planned, each with an issue:

- Changing what this computer's peer offers (#138).
- A view of the network itself (#139).
- Windows, which needs the local control transport (#84).

A mobile app would be a control client too. Before a phone holds a member key, it is settled whether it holds the member key or a key that only reaches one peer and can be taken back, since a stolen owner key cannot be undone. *(Open)*
