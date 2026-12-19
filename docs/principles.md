# Principles

These were settled with the maintainer. Nothing that goes against one of them is built without asking him first.

When a question is open, try these first. Most open questions turn out to be answered by one of them.

Sections are those of the [ranking design](design/ranking.md).

## How the network works

1. **One peer is a whole network.** Nothing is special for small networks.
2. **The algorithm decides what a peer does.** An owner sets what the peer offers: storage, CPU and memory. There are no roles and no switches. Section 17 would add the sites the peer contributes to.
3. **Joining is the consent.**
4. **Every peer computes the same answer from the same board.** Wherever it can be, a decision is worked out from the board and nothing else.
5. **The ranking is the truth about where a capture is.** A capture goes to the holders the ranking names, and a question goes to the holders the ranking names. Nothing records who was chosen, and the network depends on nothing outside its peers.
6. **Nothing else decides where data is kept or where it is looked for.** Code outside the ranking does not pick, drop or reorder the peers it names. If the ranking needs to know more, the fact goes on the board and the rule goes in the ranking. A rule the ranking cannot work out from the board is not used. This is about data that is kept. A fetcher keeps nothing, so who fetches is a separate question, as principle 9 says.
7. **A failure goes to the next in line.** The ranking cannot foresee that a peer it names is busy, cannot be reached, is full or has stopped. When that happens while data is being moved or read, the next peer the ranking names takes its place for that one piece of work: that delivery, that question, or dispatching that site. It replaces the failed peer in nothing else. This is the one exception, and nothing else chooses a stand-in.
8. **Data is durable once the next holder in line has confirmed it.** Each holder passes the data on to the next holder the ranking names, and counts its own copy as durable once that holder has confirmed it. The same rule holds at every rank, and for all kept data: captures, a saved want and its end note. Until then data can be given up and fetched again, as happens to the last few captures of a file whose writer stops. A reader or a writer that gets no answer from one rank goes one step down the ranking, and finds there everything the rank above counted as durable. How many holders a site has is the network’s choice, set by the fewest holders of a piece in section 6 of the design.
9. **The program asks the ranking one question for each job.** Who keeps a site’s files, who keeps its tables, who dispatches it and who fetches for it are separate questions, and a peer can do each job without the others. Changing who does what is then a change to the ranking, released as a version. Once this branch has landed, most work on OWC is on the board and the ranking: watching real networks, putting the facts the ranking needs on the board and improving the ranking. Anything else is the exception. In the first build one answer still serves the first three jobs.
10. **There is one program version.** A peer works only with peers on its own version.
11. **Captures are the truth.** Tables, crawls and the board can be rebuilt or asked for again.
12. **Repeated work is fine. Repeated results are not.**
13. **A question may miss captures.** About 1 in 100 is acceptable. An answer says honestly what it covers, and does not prove that nothing is missing.
14. **Fewer things that must agree, fewer timers, fewer states.**

## How we work

- **Nobody uses this yet.** There is no migration and no path kept for older data, and hostile peers are not yet a concern.
- **A tool is judged on what it does,** not on which versions line up, and it is run before it is chosen. What `main` already has counts as a candidate.
- **A fault found in `main` is fixed in place.**
