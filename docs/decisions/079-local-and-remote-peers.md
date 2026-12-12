---
id: 79
title: "The desktop app reaches a peer locally or through SSH"
status: decided
topics: [gui]
summary: "A member can use a remote peer through SSH without running a peer or keeping a member key on this computer."
---

# 79. The desktop app reaches a peer locally or through SSH

**One active connection, many saved connections.** The [start page](../glossary.md#start-page) lets a member choose a computer and network even if the last peer does not answer. Two computers can each have a peer in the same network. One computer can have peers in several networks. Switching closes the old [workspace](../glossary.md#workspace), not the peer. A remote connection needs neither a local peer nor a local member key. The app never falls back to a local peer.

**One control protocol.** The [desktop app](054-the-desktop-app-is-a-control-client.md) uses the peer's private control socket in both cases. The system SSH client handles credentials and checks the remote computer's identity. No public control port or second service is needed. SSH settings stay on this computer. This does not implement the planned `--peer` flag.

**Forward the Unix socket.** Use one dedicated SSH connection for the selected peer. Each command opens a fresh stream through the forward, just as it does locally. Closing a query stream cancels that query without closing SSH. Do not treat a successful local bind as proof that the peer answers. If forwarding is refused, explain the failure rather than switching transports or computers.

The cost is knowing the absolute remote path and keeping a short private socket on this computer. Ask the remote computer for its home directory before using the default data folder. Use the explicit data folder instead when one was supplied. Keep the local path within 103 bytes on macOS and the remote one within 107 on Linux. Use a fresh private directory, do not share an existing SSH session, and remove the local socket and directory after reaping the SSH process, even after a failure.

**Not chosen:** a remote command relaying the socket over standard input and output. It could find the socket itself, avoid a named local socket and work where SSH allows commands but not forwarding. But it needs a new command, clean binary output without a terminal, and a relay per request that must close the peer socket on input loss even when output is blocked. Both approaches returned the expected ids in the [Mac to Linux check](../architecture/gui.md#checking-the-ssh-transport). Forwarding passed the full check with the existing client and peer, without a new command or protocol change.

**Check the target.** Confirm the computer, network id and peer id when saving a connection. Before each workspace command, compare the ids from status with the saved ones. Ask for status and send the command on the same stream. Otherwise a different peer could take over the socket between the two. If either changes, block the command and ask the member to confirm a new connection. Discard late replies from an earlier selection. Never repeat a change automatically after losing its answer.

**When the peer cannot answer.** SSH can still run `owc` on the remote computer by its full path, for example to [list networks or read the diary](078-structured-network-and-diary-reads.md), start a peer or update the installation. Check the target from the network folder before starting a stopped peer. An incompatible control protocol blocks the workspace, not the update path. Explain which side needs updating. Never downgrade automatically.

**Updating a remote installation.** One executable can serve several networks. Ask the installed `owc` which peers it serves and show their ids and states before confirmation. Support only the default Linux installation with one default data folder. If the list is uncertain, leave the installation alone. Verify the download, version and control protocol before stopping anything. Stop running peers with the old executable, replace only that file and start just those peers with the new one. Check the release and both ids after each start. After a lost reply, inspect again without repeating the change.

**A new member’s first remote peer.** Check the Linux computer and show what will change before installing anything. Use the SSH user’s account and a compatible `owc`, never replace it silently. Verify the release checksum before extraction. Create the keys and access request there, save the confirmed offer before starting, and reuse the same request after interruption. Adding a peer with a one-time code is a separate choice, never a reason to create another membership.

**Three separate facts.** The app is connecting, connected or disconnected. A peer can be running, stopped or not answering; if SSH fails its state is unknown. A running peer may have no neighbours. Neither the window nor the macOS menu bar calls a network running or stopped.

**On macOS** one menu bar icon lists saved connections and marks the active one. It lets the member open the window, connect, disconnect or quit. Starting, stopping and restarting a peer belong in the window. Closing the window hides it. Quitting disconnects the app without stopping any peer.
