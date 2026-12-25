# Principles

Three principles come before everything else. The maintainer set them on 19 December 2026. When a question is open, try them first: most open questions turn out to be answered by one of them. Nothing that goes against one of them is built without asking him first.

## 1. Nothing circumvents the ranking

**Nothing circumvents the ranking functions. If a ranking cannot do something, we add data to the board and update the ranking.**

- Where data is kept and where it is looked for come from the ranking and nothing else.
- Code outside the ranking does not pick, drop or reorder the peers it names, and keeps no list of its own that does.
- A rule the ranking cannot work out from the board is not used.
- This is about data that is kept. A fetcher keeps nothing, so picking a fetcher is not placement. Fetching has a ranking of its own.

## 2. A failure falls back onto the next in the ranking

**When things fail, we always fall back onto the next in the ranking.**

- The ranking cannot foresee that a peer it names is busy, cannot be reached, is full or has stopped.
- The next peer the ranking names then takes its place for that task alone: that delivery, that question, or dispatching that site. It replaces the failed peer in nothing else.
- Nothing else chooses a stand-in.

## 3. Data is durable when the next rank has saved it

**Data is defined durable as the chain: rank(self) + 1 has saved it.**

- Each holder passes the data on to the next holder the ranking names, and counts its own copy as durable once that holder has saved it. The same rule holds at every rank.
- It covers all kept data: captures, a saved crawl, its frontier checkpoints and its end note.
- Until then it can be lost with that one computer, but OWC never discards it. A holder keeps passing on what only it has. This was decided on 25 December 2026. Before that, a writer that came back gave up its unconfirmed captures.
- A crawl or an end note that only one holder has saved is not durable yet either. The starting command says how many dispatchers have saved the request.
- A reader or a writer that gets no answer from one rank goes one step down the ranking, and another if it has to. Following the ranking down one at a time, it is very likely to get a hit in the end.

The rest of what the design holds to is at the top of the [ranking design](design/ranking.md#what-we-hold-to).
