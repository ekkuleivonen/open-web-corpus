---
id: 75
title: "The app and owc come from one build"
status: decided
topics: [gui]
summary: "Every desktop installer carries the owc built in the same release run as the app, with the same version. A release builds owc once for each system and puts that one file in the owc archive and in the desktop installers, and stops if an installer carries no owc or one of another version."
---

# 75. The app and owc come from one build

The [desktop app](../glossary.md#desktop-app) starts and talks to peers through `owc` ([decision 54](054-the-desktop-app-is-a-control-client.md)). If the app and the `owc` beside it could come from different builds, a member could have an app that speaks one version of the control protocol and an `owc` that speaks another, with nothing to tell them which one is wrong.

**One build, one version.** A release builds `owc` once for each system. The same file goes into the `owc` archive that `install.sh` downloads and into every desktop installer for that system. The app and `owc` always share one version number.

**The release checks it.** Before a release is published, it opens each installer it will ship, runs the `owc` inside, and stops if there is none or it reports another version. Each system is built on a machine that can run its own `owc`, so the check never has to be skipped.

**Not chosen:** letting the app find any `owc` on `PATH`. A member's `PATH` can hold an `owc` of any version, from `install.sh` or an older install.
