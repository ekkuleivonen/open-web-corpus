---
id: 74
title: "One data folder for the app and the terminal"
status: decided
topics: [cli, gui]
summary: "OWC keeps its data in ~/.local/share/owc on Linux and macOS, worked out from HOME alone. No other setting moves it, so the desktop app and every terminal find the same peers. Only an explicit --data points a command elsewhere."
---

# 74. One data folder for the app and the terminal

A peer belongs to a data folder and a network, not to the copy of `owc` that started it. The desktop app and `owc` commands find a peer the same way ([decision 54](054-the-desktop-app-is-a-control-client.md)), so they find the same peer only if they work out the same data folder.

**The data folder is `~/.local/share/owc`, from `HOME` alone.** This holds on Linux and macOS. Windows has no `HOME` of its own; its folder is settled with the Windows peer (issue #84), by the same rule: one place, worked out from one setting every process has. The desktop app and a terminal both have `HOME`, while other settings such as `XDG_DATA_HOME` are often set in a shell and not in a desktop session. If the data folder followed them, a member who pressed Start in the app and typed `owc status` in a terminal could be looking at two different peers.

**`--data` is the one way to choose another folder.** It is given on each command, so pointing a command elsewhere is always on purpose. The app always uses the default.

**Not chosen:** following `XDG_DATA_HOME`, or each system's own place for app data (such as `~/Library/Application Support` on macOS). Either would make the folder depend on more than `HOME`, which is the mistake this decision rules out.
