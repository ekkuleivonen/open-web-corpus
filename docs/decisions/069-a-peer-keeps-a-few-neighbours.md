---
id: 69
title: "A peer keeps a few neighbours"
status: decided
topics: [networking, peers]
summary: "A peer keeps a connection to a few neighbours, picked at random from the announcements it holds, and swaps one every few minutes. News is passed from neighbour to neighbour. Every other connection is made for a piece of work and closes when the work is done."
---

# 69. A peer keeps a few neighbours

As the program stood, a peer kept a connection to every peer it had ever reached, and asked each of them every 15 seconds whether anything was new. In a large network that is thousands of connections and constant asking. And after a network that was split came together again, two open peers that each still had other connections did not call each other, so news stopped crossing.

**A few neighbours.** A peer keeps a connection to a few peers, its **neighbours**. What every peer holds, such as announcements, watchers' notes and the map of shelves ([decision 66](066-every-peer-announces-itself.md)), is passed from neighbour to neighbour. In a network of ten thousand peers it reaches every peer in four or five steps, within seconds. A peer that is a few seconds behind does no harm: every message about a catalogue names the list of reliable peers it was worked out from.

**Every other connection is for a piece of work.** A peer connects to a librarian to take a lease, or to a holder to read a part, and the connection closes about a minute after the last message on it.

**Fewer peers, fewer neighbours.** A peer has as many neighbours as there are peers it can keep a connection to, up to its number. A network of one peer has none, and is whole ([decision 72](072-a-network-grows-from-one-peer.md)).

**A peer that has just joined** starts from the open peers it was given. The first one it reaches hands it what every peer holds, or says where to get it, and it picks its neighbours from the announcements among that.

**Picked at random, and swapped.** A peer picks its neighbours at random from the announcements it holds. An open peer lets one go every few minutes and picks another. A peer that is not open has the open peers that hold its lines as neighbours, and changes them rarely, because they are also how others reach it. When a neighbour is lost, a peer picks a new one at once.

- **A split heals.** Each side still holds the announcements of the other side's peers. A pick is from all of them, so before long one lands across the old split, and news crosses again.
- **No clumps.** Neighbours that never changed could settle into groups with few connections between them.
- **A peer is hard to surround.** To feed a peer false news, someone would have to be all of its neighbours, and the peer picks them itself, at random, and keeps changing them.

Proposed, the details:

- An open peer's number of neighbours is eight. A peer that is not open keeps as many as it has open lines, and a change of one means a new announcement.
- An open peer accepts a stated number of neighbours. When it has that many it says so, and the caller picks another.
- A peer passes news on as soon as it arrives, and now and then compares what it holds with a neighbour, so that a peer that was asleep catches up.

Weaknesses named, and not built against:

- A peer whose neighbours all vanish at once is cut off until it has picked new ones.
