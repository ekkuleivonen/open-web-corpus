---
id: 76
title: "The macOS app links its owc onto PATH when asked"
status: decided
topics: [gui]
summary: "On macOS, the desktop app's menu has Install owc Command…, which, after the macOS admin password prompt, links /usr/local/bin/owc to the owc inside the app, so updating the app updates the command. It replaces its own earlier link and asks before replacing anything else. On Linux the .deb puts owc in /usr/bin, so the command is only on macOS."
---

# 76. The macOS app links its owc onto PATH when asked

Every desktop installer carries the `owc` of the same build beside the [desktop app](../glossary.md#desktop-app) ([decision 75](075-the-app-and-owc-come-from-one-build.md)). The Linux `.deb` installs it at `/usr/bin/owc`, which is on `PATH`. A macOS app is dragged into Applications and runs no install step, so its `owc` stays at `Open Web Corpus.app/Contents/MacOS/owc`.

**The command.** The app's own menu on macOS has **Install owc Command…**. It links `/usr/local/bin/owc` to the `owc` inside the app, after the macOS admin password prompt, since `/usr/local/bin` belongs to the system. `/usr/local/bin` is on the default macOS `PATH`. The member chooses to run it; the app never asks on its own.

**A link, not a copy.** The link points into the app, so a newer app brings a newer `owc` and the two never drift apart.

**Running it again** replaces the app's own earlier link without asking. If `/usr/local/bin/owc` is anything else, such as an `owc` from `install.sh` or a link to another copy, the app asks before replacing it. It refuses while the app runs from anywhere under `/Volumes` or from a copy macOS has moved aside, since the link would point at a place that can go away. `/Volumes` holds the app's disk image, and also any other disk, so an app kept on an external disk must be moved to Applications first.

**Only on macOS.** On Linux the `.deb` already puts `owc` on `PATH`, so the command is not shown there.

Other ways were weighed and set aside: a link in `~/.local/bin`, which needs no password but is not on the default macOS `PATH`; a `.pkg` installer that places the link, which is a second bundle format beside Tauri's `.dmg`; and doing nothing beyond `install.sh`.
