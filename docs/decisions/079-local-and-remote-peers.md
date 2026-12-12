---
id: 79
title: "The desktop app controls one peer at a time"
status: decided
topics: [gui]
summary: "Choose one standalone peer on this computer or over SSH. No local peer is needed to use a remote one."
---

# 79. The desktop app controls one peer at a time

A connection names a computer, a data folder and a peer folder. Save the peer id after confirmation. Many connections can be saved, but only one is selected. The app remembers its selection separately from `owc network use`. Under [decision 78](078-the-network-starts-again.md), a network name identifies a folder, not a group of computers. SSH connects the app to a peer, never two peers to each other.

The start page is the only screen until the selected peer answers with the saved id. Check that id on the same control stream before sending a command. A replacement peer needs fresh confirmation. Switching or disconnecting closes the old connection and discards its results. Neither disconnecting nor quitting stops a peer. Never fall back to a local peer or replay an interrupted change.

For a remote computer, use the system SSH client with an already trusted computer and non-interactive login. Forward a private temporary Unix socket to the peer’s control socket. Use the remote `~/.local/bin/owc` for file reads and starts. The app stores no SSH credentials. Setup creates a stopped peer with its own key on that computer, without an invitation, an account with OWC or a local peer.
