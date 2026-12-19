# Ranking and algorithms rework

**Draft, started 17 December 2026.** The ranking trial on this branch uses signed peer reports, the board and the ranking. Holders keep whole sites and answer SQL questions. A dispatcher runs a temporary frontier for each site. Some parts are still proposals, including cutting large sites into pieces, separating archive and index holders, running a crawl through a coordinator, and all of sections 17 and 18. For how OWC works today, see [Running a peer](../running-a-peer.md). Words are used as in the [glossary](../glossary.md).

The aim is for every peer to compute the same ranking from the same board. A peer then knows which peers should fetch, keep or answer something without asking around, and without a record of who was chosen.

## What we hold to

These were settled with the maintainer. Nothing that goes against one of them is built without asking him first.

- **The three [principles](../principles.md) come first.** Nothing circumvents the ranking. A failure falls back onto the next in the ranking. Data is durable when the next rank has saved it.
- **One peer is a whole network.** Nothing is special for small networks.
- **The algorithm decides what a peer does.** An owner sets what the peer offers: storage, CPU and memory. There are no roles and no switches. Section 17 would add the sites the peer contributes to.
- **Joining is the consent.**
- **Every peer computes the same answer from the same board.** Wherever it can be, a decision is worked out from the board and nothing else.
- **Nothing records who was chosen, and the network depends on nothing outside its peers.**
- **The program asks the ranking one question for each job.** Who keeps a site’s files, who keeps its tables, who dispatches it and who fetches for it are separate questions, and a peer can do each job without the others. Changing who does what is then a change to the ranking, released as a version. Once this branch has landed, most work on OWC is on the board and the ranking: watching real networks, putting the facts the ranking needs on the board and improving the ranking. Anything else is the exception. In the first build one answer still serves the first three jobs.
- **There is one program version.** A peer works only with peers on its own version.
- **Nobody uses this yet.** There is no migration and no path kept for older data, and hostile peers are not yet a concern.
- **Captures are the only thing that cannot be rebuilt.** Tables, crawls and the board can be rebuilt or asked for again.
- **Repeated work is fine. Repeated results are not.**
- **A question may miss captures.** About 1 in 100 is acceptable. An answer says honestly what it covers, and does not prove that nothing is missing.
- **A tool is judged on what it does,** not on which versions line up, and it is run before it is chosen. What `main` already has counts as a candidate.
- **A fault found in `main` is fixed in place.**
- **Fewer things that must agree, fewer timers, fewer states.**

## When something does not fit

**Decided 17 December 2026.**

1. Stop and say what does not fit. Do not build around it.
2. Look first for how others have solved the same problem, and for what the tools OWC already uses, their documentation and their examples say.
3. A workaround of OWC’s own is the last resort.
4. Every fix, borrowed or our own, is run and checked for elegance and for performance before it is taken.
5. It is checked against what we hold to and against the direction in this document.

## Where the program does not follow the ranking yet

**Found on 19 December 2026 by reading the code. Each is a fault to remove, not an example to follow.** The four rows marked fixed describe the changes in sections 8, 9, 11 and 12. Sections 7 and 16 say a crawl has to be asked for again when its dispatcher changes, which the row on a writer that stops replaces. Sections 7, 9, 15 and 16 have holders follow the dispatcher directly. The third [principle](../principles.md) replaces that with a chain, where each holder passes the data to the next, and it settles what section 15 leaves open about who passes a capture on and when it counts as kept. So do the guides for people: [running a peer](../running-a-peer.md), [getting started](../getting-started.md), the [schema](../schema.md) and the [overview](../overview.md).

| Where | What the program does | What the maintainer has said |
|---|---|---|
| Peers on another version | It ranks them as holders and then skips them, so a site can have two working holders | Such a peer stays in the ranking as a holder that does not answer. That is a failure, so the next in line takes its place for each delivery and each question, and it catches up once it has upgraded. An upgrade moves no data. Decided 19 December 2026. Leaving such peers out of the ranking was considered first and not taken: every site with a holder that had not upgraded yet would have been copied to a stand-in and deleted again |
| A question about everything | **Fixed.** The asker asks the ranking which peers to contact. Each answers for the sites it holds and ranks first for among those that answered | The ranking names the peers to ask. For now it names every peer that offers storage, since each could be a holder of some site. For each site, the first holder in line that answers then answers for it. Decided 19 December 2026. To revisit soon after the integration: naming only the peers whose report says they hold data |
| A writer that stops in an open file | The longest copy among the holders stands | The next holder the ranking names carries on from its own copy, with the site’s unfinished wants. What other holders hold of the file beyond that is dropped and fetched again. Decided 19 December 2026 |
| Which holder answers a question | **Fixed.** The asker tries holders in ranking order, including itself only in turn | If a holder is busy, unreachable or cannot answer, try the next. Decided 19 December 2026 |
| Whether a holder may answer for a site | **Fixed.** A holder answers with what it holds and says what that covers, even just after restarting | If it has none of the site’s files, try the next holder. Decided 19 December 2026 |
| Which holder a holder catches up from | Each round a holder compares its files with one other holder and takes what it is missing. It picks that holder by turning the ranked list round to start after itself, and reversing it every other round, before any transfer has failed | The first holder the ranking names other than itself. If the transfer fails, the next. Decided 19 December 2026 |
| A board that names no holder | **Fixed.** A collection question fails rather than reading outside the ranking | A peer whose contribution cannot be read, or has any of storage, CPU or memory set to 0, refuses to start and says what is wrong. Every running peer then offers storage, CPU and memory, the ranking names at least that peer, and nothing is read outside the ranking. Decided 19 December 2026 |

Five rows follow from the second [principle](../principles.md), a failure falls back onto the next in the ranking: peers on another version, a writer that stops, which holder answers, whether a holder may answer, and which holder a holder catches up from. The rows on a question about everything and on a board that names no holder follow from the first: the ranking is asked, and what it needs is on the board. The second principle also settles four more things that were open:

- **Never knowingly down to one copy.** When the writer cannot deliver a file to a holder, it delivers to the next peer the ranking names. Section 10 planned a temporary holder and a check of who is answering. Neither is needed.
- **A holder whose disk is full.** Refusing a file is a failure, and the next peer the ranking names takes it.
- **A link to another site whose dispatcher does not answer.** The next holder in that site’s ranking takes the link.
- **A question that loses a peer part-way.** That part goes to the next holder the ranking names. Whether the query library can do this without starting the question again has not been measured.

Two plans further down rest on a fact that is not on the board. The first [principle](../principles.md) puts each in question, and neither has been decided again:

- **Section 6, how many pieces a site is in.** The number is kept by the site’s holders and asked from them, and it decides whose holders are asked for the site’s data.
- **Section 12, a site too busy for its holders.** It proposes that holders count refusals for each site and raise the copies wanted from that count, which the board does not carry.

Two things look like departures and are not:

- **Who fetches.** The dispatcher lends each address to a direct neighbour picked at random. A fetcher keeps nothing, so this is not placement and goes against no principle. It is still to change: section 15 gives fetching a ranking of its own, and until that is built the choice is random.
- **A peer that is no longer a holder keeps a site’s files until every current holder has confirmed it has them.** That is a move that has not finished.

## 1. Facts a peer could announce

These are candidates for the peer report. This is a list to choose from, not a proposal to collect everything. It covers anything that could give an algorithm a meaningful signal, whether or not OWC uses it today.

- **Changes** is how often the fact moves. A fact every peer must agree on has to move slowly.
- **Others can check** says whether another peer can observe the fact for itself, or has to take the peer’s word.
- **On `main` today** says where a peer already announces it, if anywhere.

On `main` a peer announces eight of these in its contribution report: additional storage, bytes stored, CPU and memory contributed, roles, IP country, and CPU time and resident memory over one measured period. It publishes a report at startup and every three hours. Other peers keep it for six hours, in memory.

### Capacity

| ID | Fact | What it could tell an algorithm | Changes | Others can check | On `main` today |
|---|---|---|---|---|---|
| C1 | Additional storage | How much more it can take, and its share of new files | Hourly | Partly: a full peer refuses | Contribution report |
| C2 | Bytes stored | How much it already carries | Hourly | No | Contribution report, in OWC usage |
| C3 | Bytes stored by kind: originals, copies of sealed archives, parsed parts, crawl records | What is filling it | Hourly | No | No |
| C4 | CPU contributed | How much fetching, parsing and SQL it can run | Rarely | No | Contribution report |
| C5 | Memory contributed | The largest capture or query it can take | Rarely | No | Contribution report |
| C6 | Capacity: total cores, memory and filesystem space | The size of the computer behind the contribution | Rarely | No | Same fleet only |
| C7 | Measured parsing speed | Cores differ, so who builds tables fastest | Rarely | Yes, by timing its work | No |
| C8 | Disk kind and measured read speed | Who answers SQL fastest | Rarely | Partly, by timing replies | No |
| C9 | Measured upload speed | How long a copy or a repair takes | Daily | Yes, by timing a transfer | Direct neighbours only |
| C10 | Measured download speed | How fast it can fill up or catch up | Daily | Yes, by timing a transfer | The field exists; nothing measures it |
| C11 | Reachable directly, or only through a relay | Relayed transfers are slower and use someone else’s relay | When its network changes | Yes, by connecting | No |
| C12 | Metered connection, and allowance left this month | Whether to send it repair traffic | Daily | No | No |
| C13 | Roles | Which kinds of work to offer it | Rarely | Partly: it refuses other work | Contribution report |
| C14 | Free work slots and queue length | Whom to ask this second | Seconds | Yes: it answers that it is busy | Only as a busy reply |

### Reliability

| ID | Fact | What it could tell an algorithm | Changes | Others can check | On `main` today |
|---|---|---|---|---|---|
| R1 | Running since | Peers that have run for long tend to keep running | On start | Partly: others can note when they first reached it | No |
| R2 | First seen in this network | Don’t lean on a newcomer yet | Never | Yes: others saw its fleet binding arrive | No |
| R3 | Share of time running over 24 hours, 7 days and 30 days | How many copies its files need | Daily | Partly, by contacting it now and then | No |
| R4 | Hours of the day it usually runs | Choose holders whose hours cover each other | Weekly | Partly, as for R3 | No |
| R5 | Restarts and crashes in the last week | A flaky computer | Daily | No | No |
| R6 | Laptop or always-on; battery or mains | How likely it is to stop soon | On change | No | No |
| R7 | Planned absence: back at a given time, taking no new work, or leaving for good | Wait instead of repairing, or hand its files on first | On event | No | Leaving only, as a removal by its fleet |
| R8 | CPU busy over the last 24 hours | A smaller share of work for a busy peer | Daily | No | In part: OWC usage covers one measured period |
| R9 | CPU busy over the last 30 minutes | Which copy to query now | Minutes | Partly, by timing replies | No |
| R10 | Memory in use | Whether a large capture or query fits now | Minutes | No | In part: resident memory in OWC usage |
| R11 | Last full check of its own files, and damage found | Whether a stored file is still readable | Weekly | Yes, by asking for a file and checking its hash | No |
| R12 | Disk warnings and recent write errors | Move files away before the disk fails | On event | No | No |
| R13 | Transfers finished and failed, requests refused as busy, usual reply time | Whether it does the work it accepts | Daily | Yes: the peers it worked with saw the same events | No. Each peer remembers confirmed writes, in memory |
| R14 | Clock offset | How far to trust its timestamps | Daily | Yes, by comparing clocks | No |
| R15 | Software version | Which behaviour to expect | On upgrade | No | Same fleet only |
| R16 | Parser version | Who can build or answer for which parsed index | On upgrade | Yes: it refuses a capture for another version | With each capture and parsed description, not in the report |

### What it holds now

| ID | Fact | What it could tell an algorithm | Changes | Others can check | On `main` today |
|---|---|---|---|---|---|
| H1 | Counts of sealed archives, parsed parts, captures and sites | The rough size of what it holds | Hourly | No | No. `owc status` shows them on the peer itself |
| H2 | One fingerprint over everything it holds | Two peers that should hold the same files compare in one message | On each change | Yes, by spot checks | No |
| H3 | A capture fingerprint per site | Find the site that differs without listing files | On each change | Yes, by spot checks | In part: per network, site and crawl, compared on request |
| H4 | Share of the files it should hold that it has | Don’t count a peer that is still filling up as a copy | Hourly | Yes, by asking for files | No |
| H5 | Compact summary of the sites it holds | Find copies nobody expected | Daily | Yes, by asking | In part: parsed descriptions name sites to directory peers |
| H6 | Newest and oldest capture per site | Who has the latest, and where a site’s history sits | On each change | Yes, by asking | In part: parsed parts give first and last keys |
| H7 | Captures saved but not yet in its tables | Whether its SQL answers are behind | Minutes | Yes, by asking for a capture | Parsed descriptions give committed and ready counts |
| H8 | Parser versions it has tables for | Who can answer under which parser | On upgrade | Yes, by asking | Parsed descriptions |
| H9 | Parsed parts warm in memory | Which copy answers fastest now | Seconds | Partly, by timing replies | No |
| H10 | Its most-queried sites | Which sites to split or copy more widely | Daily | No | No |
| H11 | Latest agreed deletion of pages it has applied | Whether it might still serve deleted pages | On event | Partly, by asking for a deleted page | No |
| H12 | Sites it is fetching, waiting on or refused by | Whose turn it is to fetch, and who can’t | Minutes | Partly: it declines the work | No. A helper only declines an invitation |

### Who it is and what it will do

| ID | Fact | What it could tell an algorithm | Changes | Others can check | On `main` today |
|---|---|---|---|---|---|
| W1 | Peer ID and fleet ID | Copies within one fleet fail together | Never | Yes: the fleet binding is signed | Signed fleet binding |
| W2 | IP country | Spread copies; fetch from where a page is served | When its network changes | Partly, from its addresses | Contribution report |
| W3 | Network operator | Sites block some operators, and one operator’s outage takes its peers together | When its network changes | Partly, from its addresses | No |
| W4 | Home or data-centre address | Sites treat them differently, and home peers sleep | Rarely | Partly, from its addresses | No |
| W5 | Shares a public address with another peer | Same building, same power cut | When its network changes | Partly, from its addresses | No |
| W6 | Windows, macOS or Linux | One fault can stop one platform, so mix holders | Never | No | No |
| W7 | Can render pages in a browser; has IPv6 | Which fetching it can do | Rarely | Yes, by the result | No |
| W8 | Content it won’t hold | Leave it out for those files | Rarely | Yes: it refuses | No. Roles only |
| W9 | Sites its owner asks about | Put files near the people who query them | Weekly | No | No |

### Three ways to sort the list

- **How fast it changes.** If every peer must reach the same answer, the facts behind that answer have to be the same everywhere, so they must move slowly. Anything that moves in minutes can only help a peer choose for itself, from the replies it gets.
- **Whether others can check it.** Speed, reply time, reachability and whether a file is stored can be observed by the peers that deal with it. Running time, disk health and battery can only be claimed.
- **What it reveals about the owner.** Hours of running, address type and most-queried sites describe a person, not just a computer. Anything added belongs in [what others learn](../running-a-peer.md#what-others-learn).

## 2. How a peer report is posted and the board is kept

**Decided 17 December 2026, after three ways were built or run.** A peer signs its peer report and sends it to the whole network at once over [iroh-gossip](https://github.com/n0-computer/iroh-gossip). Neighbours also compare a short summary of their boards and fetch whatever differs, so a missed report is a delay and never a gap. The signing, the checks and the comparing are OWC’s own. iroh-gossip does the passing on.

### When a peer writes

- At startup.
- When a fact in its peer report changes.
- On a slow repeat, as proof that it is still there. Without the repeat nobody can tell an unchanged peer from a silent one.

Figures that drift, such as bytes stored, are refreshed only at the repeat.

A peer report stays up for a set time after it was posted. After that it is off the board, unless the peer has renewed it. How long it stays up is a network setting, as section 10 sets out. The repeat comes four times within that time, and at least every six hours.

A short repeat is ruled out. The facts every peer must agree on move slowly, and a short repeat from every peer would cost each of them gigabytes a month in a large network.

### How a peer report reaches everyone

```
 a fact changes
 (a120) ── its signed report ──▶ iroh-gossip ──▶ every running peer
                                                 each checks it, and keeps it if it is newer

 a link comes up, and every 2 seconds
 (k310) ── "what does your board add up to?" ──▶ (j990)
        ◀── a short summary ──
 the same:    done
 different:   (k310) lists the peers it holds a report from, with their counters,
              and (j990) sends back the reports that are newer or missing
```

Everyone learns a120’s facts. j990 learns which peers k310 has heard from.

- **Live.** A new report is broadcast to the whole network at once. In the test world it reached the last of 50 peers in about two seconds.
- **Repair.** Neighbours compare a short summary of their boards when a link comes up and every two seconds. Only if the summaries differ do they exchange anything more. A peer also compares when it learns a new fleet binding and when it wakes.
- **A newcomer** compares with its first neighbours straight away.
- **Not kept on disk.** A peer that restarts posts its own report again and gets the rest from a neighbour.

### Which report wins, and when one is off the board

- **A peer’s reports are ordered by a counter the peer keeps on disk.** The counter is signed with the report. A higher counter wins, whatever the posting times say.
- **The counter never starts below the current time.** So a clock that steps back does no harm, and a peer that has lost the file is still heard.
- **A report’s age is judged by its signed posting time.** A report dated ahead of the reader’s clock is refused. One that has been up longer than the set time is dropped.

### What OWC checks before keeping a report

| Check | How |
|---|---|
| Who wrote it | The peer’s signature, checked with its signed fleet binding |
| That the peer is known | A report is kept only from a peer whose fleet binding has arrived and that has no removal |
| That it is not from the future | A report dated ahead of the reader’s clock is refused |
| That it is newer | Its counter is higher than the one held |
| That only admitted peers take part | Broadcasts travel over connections that passed admission, and a peer compares only with direct neighbours |

### What "matched" means

`owc board` says when this peer’s board last matched a neighbour’s. It cannot say that every peer has the same board. In a test, 49 peers agreed exactly while a fiftieth, cut off from them, held a newer report.

### What running it showed

In the test world, with real admission and five runs at each size. Seconds, median and worst. These runs compared every two seconds.

| Peers | A change reaches the last peer | A newcomer has the whole board | Back in step after a cut |
|---:|---:|---:|---:|
| 4 | 0.8 and 2.0 | 1.5 and 1.7 | 0.1 and 0.4 |
| 10 | 0.6 and 2.1 | 0.6 and 1.2 | 0.2 and 0.3 |
| 50 | 2.3 and 4.2 | 2.3 and 2.4 | 0.7 and 1.3 |

- A broadcast dropped on purpose was repaired by the next comparison.
- A report from an author nobody knew reached all nine other peers, four of them by relay. None kept it.
- A peer that was not admitted received nothing.
- A peer that had lost its fleet bindings and its counter was whole again in under a second.

### What this costs

- **A made-up report is passed on, though never kept.** iroh-gossip relays a message before OWC has checked it, so an admitted peer can make others carry junk. This is left open while hostile peers are not yet a concern.
- **Comparing costs traffic at rest.** Every two seconds it is about 0.8 MB an hour each way for a peer, roughly 600 MB a month. Comparing less often was tried and cost more in all, as set out below.
- **A peer at rest sends a lot, and little of it is the board.** In the test world a peer sent 7 to 13 MB an hour with the board comparing every two seconds, and 8 to 19 MB an hour on `main`. That is several GB a month for an idle peer. Nobody has looked into why yet.
- **The board is only as fast as the fleet bindings under it.** A report from a peer whose binding has not arrived yet is refused. On an overloaded machine, two runs left a newcomer short of a few bindings after 90 seconds.
- **After a quick restart, the other peers keep the peer’s previous report for about half a minute** in small networks, until their old connections to it time out. The peer stays on the board meanwhile.
- **A peer holds at most 1,024 reports.** A larger network needs that raised.
- **The broadcasts disturb `main`’s own messages to neighbours, and a repair of ours covers for it.** iroh-gossip stops sending neighbour-only messages to a neighbour that has sent it a repeated broadcast. So the comparison between neighbours also carries a short summary of those messages and repairs what was missed. That costs up to 3 MB an hour more for a peer at rest in a network of 50. An open change upstream fixes the cause, and the repair goes when that is released. Giving the board its own topic was tried: newcomers then took over 35 seconds, because admission timed out before a first neighbour appeared.
- **One signed report is about 1.4 KB.**

The 180-second contributions that `main` sends to direct neighbours to choose peers are a separate matter. They are settled with the rankings.

### Tried and set aside

| What | What running or reading it showed |
|---|---|
| Comparing with one neighbour every five minutes, as `main` does for contribution reports | Built and run. It was correct, but a change took 14 minutes to reach four peers and 29 minutes to reach ten. |
| Comparing every 30 seconds | Built and run. The comparison messages fell from 0.8 MB an hour to 0.06. But all that a peer sent at rest rose, from 13 MB an hour to 29 with 50 peers. Comparing every two seconds had kept the connections between neighbours open. At 30 seconds they close in between, and opening one again costs far more than the message it carries. |
| Checking a report before passing it on, without iroh-gossip’s broadcast | Run in a study with 50 peers. It was the fastest, at 0.1 seconds, and passed no made-up report on. It needs more code of OWC’s own and used about four times the traffic for a change. |
| [iroh-docs](https://github.com/n0-computer/iroh-docs) 0.101.0 | Built and run. It sends a report’s content separately from its signed entry, and the content did not always follow. In a ten-peer run, six peers had an entry and never got its content. It also never expires anything, and needed an unreleased upstream commit to work with the libraries `main` uses. |
| [iroh-smol-kv](https://github.com/n0-computer/iroh-smol-kv) 0.5.0 | Run. It stamps each write with the system clock and stopped working when the clock was stepped back five minutes. It also re-sends everything it holds on a timer. |
| [iroh-willow](https://github.com/n0-computer/iroh-willow) | The [published crate](https://crates.io/crates/iroh-willow) is an empty placeholder. |

## 3. Peer report, version 1

**Decided 17 December 2026.** This is a first guess. It will change as we learn more.

The peer ID and the time of posting are signed along with the report, so they are not fields of it.

| Field | What it is | Why it is included |
|---|---|---|
| Storage offered | The most storage the peer will use for OWC in this network | One of the three things an owner offers. The program suggests it from the hardware and the owner can change it |
| Bytes stored | How much OWC has stored on the peer | With storage offered, it shows how full a peer is and whether files are spread fairly |
| Storage counted | The share of its storage offered that the ranking counts. The peer lowers it a step when it passes 90% full | Every peer then computes the same ranking for a peer that is filling up. See section 6 |
| Fleet ID | The peer’s fleet | Peers in one fleet tend to fail together |
| IP country | As in the glossary | Where a fetch comes from, and where copies sit |
| Software version | The one version of the program | It tells others how this peer behaves. See section 4 |
| When it is usually running | For each hour of the week, in UTC, the share of that hour the peer was running, with the number of weeks measured | How much a peer can be counted on, and at which hours. Holders are chosen so that their hours cover each other. A short history marks a newcomer |
| CPU busy over the last 24 hours | The share of its CPU that OWC used | Whether a peer is carrying more than it comfortably can |
| Work done in the last 24 hours | Captures fetched and queries answered | Whether work is spread evenly |
| Download and upload speed | Measured from real transfers | What a peer can fetch and hand over. Fetchers are chosen by this, not by storage |
| CPU and memory offered | What OWC may use on the peer. The program suggests both from the hardware and the owner can change them | How much table data a peer can serve, and how much it can fetch at once. Rendering pages in a browser needs both |

Everything else in section 1 waits until we have a reason to add it.

### Still to decide

- How much table data a core and a gigabyte of memory can serve.
- How CPU busy is measured, and against what.

## 4. One version

**Decided 17 December 2026.** There is one version for the whole program, and the peer report carries it. Any change to something peers must agree on raises it: the report, a ranking, the parser or anything else.

- Same version means same behaviour.
- A newer peer knows what older versions did. An older peer knows only that a higher version is newer than itself.
- A peer works only with peers on its own version. It treats the rest as asleep.
- Peers upgrade themselves. Section 14 sets this out.

An older peer cannot tell a harmless release from a breaking one, so it treats every newer version as breaking. That is deliberate. It keeps versioning to one number, and it encourages people to upgrade.

An older peer must still be able to read a newer report. So the report only gains fields. A reader keeps the ones it doesn’t know and passes them on unchanged, so the signature still checks for the next peer.


## 5. One ranking

**Decided 17 December 2026.** There is one way to compute a ranking. A purpose only changes what the ranking is computed for and what peers are weighed by.

```
ranking(board, key, weight) -> [peer ID]

    board   the peer reports that are up
    key     what the ranking is for
    weight  what peers are weighed by
    returns every peer on the board, in order, best first

choose(ranking, enough, fits = any) -> [peer ID]

    walk the ranking, taking peers that fit, until `enough` says the peers taken will do
```

`enough` can be a plain count, or a rule about the peers taken so far.

- Same board, key and weight give the same answer on every computer. Nothing inside uses the network, a clock or randomness.
- "Who should hold it" and "who probably has it" are the same call.
- With one peer on the board, the answer is that peer.
- A peer joining or leaving moves a few positions, not the whole order.

A ranking does not say whether a peer really has something or is running right now. For that you ask the peers it names.

What a peer does is decided by the algorithm, not by its owner. An owner sets what the peer offers: storage, CPU and memory. The program suggests all three from the computer’s hardware, and most owners never change them. Someone who knows what they want can, for example by offering a big disk and little CPU to help with the archive. There are no roles, and no switches for fetching, coordinating, keeping or answering. If peers turn out to be overloaded, the ranking is adjusted.

In the first build, holders are weighed by storage offered. That is read as half the size of the peer’s disk, or less if the owner has set a lower limit. It is a figure that does not fall as the peer fills, so filling up moves no site. Systems that place data by weight, such as Ceph and Swift, take the weight from capacity for the same reason. Whether a peer has room for a capture is still checked against the space it really has.

In a simulation of 10 peers and 15,000 copies, weighing by the space a peer has left moved 2,423 copies as peers filled. Weighing by capacity moved none. A peer halving its offer moved 717, and a peer joining moved 2,685, which is about its share. Fetchers are weighed by what they can fetch, which has little to do with disk. Beyond the key and the weight, a second way of ranking is added only when a measurement shows a purpose needs it. Section 15 sets out four jobs that follow the first build, each with its own weight.

### Still to decide

- What happens to a peer whose disk is mostly taken by other things. Its weight says it has room that it does not have. The fullness step in section 6 is meant for that and is not built.

## 6. A site’s captures are kept together

**Decided 17 December 2026. Revised the same day after two outside reviews.** Captures are kept by site, in pieces. A small site is one piece. The peers that keep a piece are its holders.

**A capture is kept by the holders of its piece: the three to six peers the ranking names for that piece.** In the terms of section 5, that is `choose(ranking(board, piece, storage offered), enough holders)`.

```
 ranking for example.com:   a120   j990   c771   b202   k310 …
                            └───── holders ─────┘
```

- Any peer can work out who holds a capture from the capture and the board. Nothing depends on who had room on the day the capture arrived.
- A small site stays whole on its holders. A page’s history sits in one place, and a question about the site goes to one peer.
- A peer that joins high in a piece’s ranking becomes a holder and pulls the piece to itself. The peer it displaced can then let go, as section 10 sets out.

All of this happens inside the algorithm. Code outside it only asks who holds an address or a site.

### A big site is cut into pieces

A site too big for one piece is cut into 2, 4, 8 or more equal pieces. A capture’s piece comes from a hash of its address. So any peer can work out the piece from the capture alone, and every capture of one address is in the same piece.

```
 example.com in four pieces, each with its own ranking

 piece 1    a120 · j990 · c771
 piece 2    b202 · a120 · k310
 piece 3    f400 · c771 · j990
 piece 4    k310 · b202 · f400
```

One fact is needed that the board does not carry: how many pieces a site is in. The peers that the ranking names for the site itself keep that number. It only ever grows. A peer that does not know it asks one of them.

Most sites are never cut. In a simulation of 6,000 sites with a few very large ones, 137 were.

In the sections that follow, "the site’s holders" means the holders of its one piece. For a site that has been cut, it means the peers named for the site itself.

### A peer that is filling up takes less

Holders are weighed by storage offered. A peer that passes 90% full lowers the share of its storage that counts by one step, and posts that in its peer report. Every peer then computes the same ranking, with a little less for the full peer. The pieces it no longer ranks for move to the peers that now do.

- Fullness is all a peer has to say about its capacity. Nobody needs to know how big a site is.
- It changes in steps, and rarely. A peer near the line does not send pieces back and forth.
- The step comes at 90% so that a holder still has room for new captures while pieces move away.

In the same simulation, storage was 60% used. Weighing by storage offered alone asked 6 of 200 peers to hold more than they offered. With the step, no peer went over 90%, and settling moved 0.2% of all copies.

### Three to six holders, picked with an eye on their hours

Every piece has at least three holders and at most six. Both numbers are network settings. Within them the algorithm does its best.

The first holder is the first peer in the piece’s ranking. Each of the others is picked from the next few peers in the ranking: the one whose usual hours add the most to the hours already covered. Each peer report says when the peer is usually running, for each hour of the week.

```
 a weekday, in UTC        0        6        12        18       24
 a120  office, Helsinki            ██████████
 j990  office, Helsinki            ██████████
 c771  office, Seattle                          ██████████
 b202  office, Tokyo      ████████                          ██
```

a120 is first in the ranking, so it is a holder. Of the next three, c771 and b202 each cover hours that nobody covers yet, so they are taken. j990 keeps the same hours as a120 and is passed over.

After the fewest, the algorithm keeps adding holders the same way while the holders so far are expected to be reachable for less than 99% of the week. It stops at the most, or sooner if the next few peers would add almost nothing. The 99% belongs to the algorithm and is the same in every network.

- A piece never has fewer holders than the fewest, however good their hours look. That number is about not losing a capture. The hours are about reaching it.
- Where every peer is always on, every piece has three holders: the first three in the ranking.
- Where peers keep different hours, a few pieces get a fourth, fifth or sixth holder. In a simulated network of mixed hours, three holders could be reached for 94% of the week. Three to six could be reached for 99%, using 13% more storage.
- Where few peers can be counted on, pieces get more copies, spread over less reliable peers. In a simulated network with no always-on peers, three holders could be reached for 68% of the week and three to six for 89%, using nearly twice the storage.
- A peer in a fleet already chosen is passed over. Peers of one owner tend to stop together.
- With fewer peers than the fewest, the algorithm takes what there is. One peer on the board means one holder.

### What this costs

- A big site needs one number that is not on the board: how many pieces it is in.
- Pieces move when a full peer lowers its weight, and when a site is cut.
- Where few peers can be counted on, nearly every piece goes to the most holders, and the network holds about half as many sites.
- Where hours matter, peers that are always on are picked more often. In the simulation they carried 1.3 to 1.4 times their share.
- The holders of a piece, and how many there are, can change as peers’ usual hours drift. So usual hours on the board change slowly and in coarse steps.
- A peer’s usual hours are its own claim, and a newcomer has none yet.
- The board shows when each computer is usually on. That says something about its owner’s habits.

### What a site’s holders do

They keep its captures, build its tables, answer questions about it and run its crawls. Fetching is shared with other peers, as section 7 sets out. Holders can be in any country.

That is the first build. Section 15 sets out the split that follows: some holders keep the files, others build the tables, and a coordinator runs the crawl.

A site that is too busy for its holders needs more copies. Section 12 sets out how.

### A crawl is just a query

Every capture says which crawl it belongs to, so "what did this crawl collect" is a question over captures. The only thing kept about a crawl is its request, as section 7 sets out. Most crawls target one site anyway.

### Still to decide

- How big a piece may be before a site is cut.
- What moves when a site is cut, and whether its first piece stays where the site was.
- The size of a step, and when a peer raises its weight again.
- How coarsely a peer’s usual hours are read.
- How many peers down the ranking the algorithm looks for the right hours.
- How little a peer must add to be worth another copy.

## 7. Collecting a site

**Decided 17 December 2026. Revised the same day.** Fetching is separate from keeping. A site’s holders run its crawls, and many more peers can fetch for them. A crawl is disposable. Its request and end note are kept with the site.

In the first build a holder runs the crawl. Section 15 sets out the coordinator that takes over that job, and section 16 the frontier, which makes a crawl a want and gives every site one dispatcher.

```
 (Maya’s peer) ── "collect example.com, up to 10,000 pages" ──▶ holders: (a120) (j990) (c771)

 a120 has the turn. It hands out addresses and takes back captures:

 (a120) ── "fetch /terms" ──▶ (j990)   a holder
        ── "fetch /about" ──▶ (c771)   a holder
        ── "fetch /blog"  ──▶ (b202)   next in the site’s fetch ranking, a laptop that happens to be on
        ── "fetch /docs"  ──▶ (k310)   next again
        ◀── signed captures ──

 (j990) (c771) follow a120’s feed for the site      b202 and k310 keep nothing
```

A fetcher learns only the addresses it was given.

- **The request goes to the site’s holders and stays with the site.** It says what to collect and how much. The dispatcher saves the named want in the site’s file before it lends the first address. It replies and starts collecting without waiting for the other holders. The reply counts confirmed copies, not offers. The peer that asked can stop once another computer has a copy.
- **One holder runs the crawl.** It hands out addresses and takes back captures. It keeps the list of what to fetch next in memory, and nobody else needs that list. It sends the saved want, captures and end note directly to each other holder on their shared feed, as section 9 sets out.
- **The starter need not stay connected.** The dispatcher collects independently of the reply stream. Automatic takeover is not in this build.
- **Each peer follows its own board.** While boards differ, several dispatchers can collect the same site. Refusing another dispatcher’s file does not stop it collecting. When the boards agree, only the dispatcher they name carries on. The holders exchange the sealed files.
- **Repeated work is fine.** Fetching a page twice wastes a little and harms nothing. Each fetch is a real capture with its own capture ID, and no capture is counted twice in an answer.
- **The site’s dispatcher dates its captures.** A loan carries the time at lending. The fetcher adds the time on its steady clock from receipt until the response. The dispatcher measures the interval from lending to receipt of the reply on its own steady clock. A date before lending or later than the lending date plus that interval is a lost loan. A dispatcher fetching for itself uses its own clock.
- **A fetcher keeps nothing.** It gets an address, fetches it, signs the capture and hands it back. If the connection breaks or the reply does not come before the deadline, the fetcher’s copy is lost and the dispatcher fetches the address itself at the site’s pace. Fetching needs almost no memory of the past, so a peer that is rarely on, or whose disk is full, can still be a good fetcher.
- **One place sets the pace of a crawl: the holder running it.** A crawl is as fast as the number of peers fetching for it, up to what the site can take. The holder starts cautiously, adds fetchers while the site keeps answering as quickly as before, and pulls back when the site slows down or refuses. The rule is simple at first and improves with releases.
- **The site’s holders are asked to fetch first,** because their captures need no extra step. Then come other peers, in the order of the site’s fetch ranking.
- **Fetchers are weighed by what they can fetch:** bandwidth, CPU and memory, not storage offered. Rendering pages in a browser is coming, and it needs CPU and memory.
- **A crawl can ask for fetchers in one IP country.** That restricts only the fetchers. Holders can be in any country.
- **The crawl is done when its limit is reached or nothing is left.** The dispatcher writes an end note with the time and outcome, never dated before the start. Status asks only the starting site’s ranked holders. It counts replies for the want and that site’s captures separately and says when the pattern can reach other sites that are not counted. A missing or shortened reply makes the page count a lower bound. Without a note the want is still collecting. After a split, count each matching capture ID once through the later end, even if the total goes over the limit.
- **One crawl per site at a time** was the first plan. Section 16 replaces it: a site has one queue that serves every want.
- **Asking again is normal and wanted.** Repeated crawls are how a site’s history is built. Each one makes new captures.
- **Dropping repeats is not built.** The plan was to drop an incoming capture when the holder already has one of the same address with the same content from the last 60 minutes. Section 16 leaves freshness for later.

### What this costs

- A capture travels one extra step, from the fetcher to a holder, unless the fetcher is a holder.
- If the dispatcher stops before a second holder confirms, the only copy of a want may be on the stopped computer.

### Still to decide

- How a peer’s bandwidth, CPU and memory become one weight.

## 8. Asking a question

**Decided 17 December 2026. Revised 19 December 2026.** A question goes to the peers that keep what it asks about. The asker decides which peer answers for what, and the answer always says how many of those peers answered.

```
 about one site
 (Maya’s peer) ── "what changed on example.com this year?" ──▶ (j990), its first holder
               ◀── the answer, and what it covers ──

 about everything
 (Maya’s peer) ── "how many sites mention arbitration?", and who it is asking ──▶ every peer offering storage
               ◀── each peer answers for the pieces that fall to it ──
```

For a named site, each holder tried learns the site’s name. A holder doing the work sees its part of the question.

### Which peers a question should touch

| The question | Peers it should touch |
|---|---|
| Reads no collection data, such as `SHOW TABLES` | Only the peer asked |
| Names one address | One holder of its piece |
| Names one site | One holder of each of its pieces. For most sites that is one peer |
| Names several sites | The same, for each site |
| Reads the collection without limiting every input to named sites | The peers the ranking names on the asker’s board, for now every peer offering storage |

An exact address identifies its site. A date, a capture ID, a crawl ID or words in the text do not, so those questions go to every peer offering storage.

Asking for one page’s history is expected to be common. An address names its site and its piece, so that question goes to one peer. A holder keeps a piece’s captures in order of address and then date, so it reads one page’s history without touching the rest.

### One question, one view

The asker works out from its own board which peer answers for which piece, and sends that along with the question. A peer answers only for what the asker gave it. It does not use its own board to decide what to count.

Boards can differ for a moment. If two holders of a piece each decided for themselves, both could count it, or neither. For a question about everything, the asker sends the same list of available peers and their storage offers to each of them. Each peer ranks that list for every site it holds and reads the site only if it comes first. A lone peer offering storage ranks first for every site it holds.

If the board names no holder, a collection question fails, whether or not it names sites. The asker never substitutes its own copy. Questions that read no collection data still run locally.

This counts a site at most once. For a question about everything, if the first peer has not yet received the site, nobody counts it. There is no list of sites to check against, so even an answer from every peer can miss captures.

### How it is answered

- **First the asker asks the peers it should touch whether they are there.** The question then goes only to the ones that say yes.
- **The answer says "8 of 10 peers answered".** Ten is the number it should have touched.
- **If a peer stops halfway, the question starts again without it.**
- **For a named site,** the asker tries one holder at a time in ranking order. It tries the next only if the holder is busy, cannot be reached or cannot answer, including when it has none of the site’s files. The asker reads its own copy only in turn. The answer gives the peer ID for each site answered and names any missing sites. If none can be read, the question fails.
- **For a question about everything,** the first peer in each site’s ranking among those that answered counts the site. If it is behind, it counts only what is already in its tables.
- **For both kinds of question,** the answer says how many of the archived captures on the selected holders are in their tables.
- **The asker discards the previous rows on a retry.** For a named site it skips failed holders for this question only. For a question about everything the remaining peers rank again.

Holders follow the open file of whoever is collecting, as section 9 sets out. So every holder has the newest captures within seconds. An answer covers what the holder’s tables include so far, and says so.

### What a tool does

OWC reads the site restrictions from DataFusion’s plan. It groups the work into one assignment per answering peer. DataFusion Distributed carries the inputs from those peers. DataFusion on the asker finishes any work the holders cannot do, even when that means sending whole columns back.

### What this costs

- Nobody has a list of every site. If all the holders of a site are off, a question about everything cannot know that site is missing. It can only say how many peers answered. Having several holders keeps that rare.
- A question about a big site goes to one holder of each piece.
- A question that reads the collection without limiting every input to named sites asks every peer offering storage on the asker’s board. A question that reads no collection data stays local.

### Later

Text search is for later. However it is done, it needs its own index. Where that index lives is not decided.

### Still to decide

- How asking every peer holds up in a large network.
- Whether the library can carry on past a peer that stops, so the question need not start again.

## 9. Keeping copies the same

**Decided 17 December 2026. Revised the same day.** A piece’s holders hold the same files, byte for byte. One peer writes a file, and the holders copy it as it grows.

Section 15 adds index holders, which read the same files to build tables and do not keep them.

```
 (k310) collects example.com and writes the open file
    │   each capture as written, in the same order
    ├──▶ (a120)   appends the same bytes, builds its tables
    ├──▶ (j990)   appends the same bytes, builds its tables
    └──▶ (c771)   appends the same bytes, builds its tables

 k310 seals: "the file ends here, its hash is X"
    the holders seal at the same point and check the hash

 j990 was asleep and missed two sealed files
 (j990) ── "which sealed files do you have for example.com?" ──▶ (a120)
        ◀── their hashes ──
 (j990) ◀── fetches the two it lacks ── (a120)
```

The writer and the holders learn which captures were collected. Nobody else does.

- **One peer writes an open file.** It is the peer collecting the site. That is one of the holders, or a peer that hands the piece to its holders.
- **Two holders share one feed for all their sites.** The dispatcher sends to each other holder. Either peer can be the dispatcher for a different site on the same feed. A peer follows only if its own board names it as a holder and the writer as dispatcher.
- **Follow the site while a file is open or a want is unfinished.** On starting up, the dispatcher looks for both. If it seals a file with work left, the next file arrives on the same feed without another offer.
- **Holders confirm what they have saved.** Each appends the same bytes in order, checks the hash and replies with the file number, end and hash. It builds its own tables locally.
- **Holders following the file normally get a capture’s bytes within seconds.** A holder whose board names another dispatcher can refuse the file for as long as the boards differ.
- **Its tables follow as fast as a holder can build them.** In the first build that is about 27 captures a second. During a faster crawl a holder’s tables fall behind, and its answers say how far.
- **An open file is sealed when it reaches a set size or age.** The writer says where the file ends and what its hash is. The holders seal at the same point and check the hash. A sealed file never changes.
- **Sealed files are the same on every holder, so comparing is comparing hashes.** Two holders agree on a piece when they have the same sealed files.
- **A holder that lacks a sealed file fetches it** and checks it against its hash.
- **Periodic checks of sealed files are not built.** The plan is for a holder to re-read its sealed files from time to time, check each against its hash and fetch any damaged file again.
- **A holder can answer straight after restarting.** It reports how much of its own archive is in its tables. Comparing files helps it catch up, not decide whether to answer.
- **A writer that is not a holder lets go of the site** once it has no open file for it and the holders have confirmed every sealed file, as section 10 sets out.

### When the writer stops

The holders’ copies of an open file can then be of different lengths. Each is the beginning of the same file, so the longest is right.

- **When the file reaches its age, the first holder in the piece’s ranking that is running seals it** at the longest copy among the holders it can reach, and says so. Those holders match it.
- **A holder that was out of reach seals its own copy.** One open file can then end as two sealed files, one the beginning of the other. That is allowed. Holders exchange sealed files, so every holder ends with both, and a capture is counted once. Nothing waits for a holder that may never come back, and nothing is voted on.
- **Captures the writer took in but never sent are still only on the writer.** If it comes back it seals its own copy, and the holders take that file too.
- **A holder keeps one open file per site.** If it needs to write or follow a different dispatcher’s file first, it seals what it has. A longer copy can still arrive as a sealed file. The dispatcher seals its own open file to make room for a missing sealed file.
- **If a holder returns to a file it has already sealed,** it tells the dispatcher when it asks for the file. If the dispatcher is still writing that file, it seals it straight away. The holder can then fetch the whole file by hash and follow the next one from the start.
- **A piece is a set of sealed files, in no order.** They can come from different writers over time.
- **Each peer numbers captures for itself.** A holder keeps the writer’s bytes exactly as they are and gives each capture its own local number, so files from different writers never clash. The number shows in no answer.
- **A capture that ends up in two sealed files is counted once,** by its capture ID.

### When holders compare

Two things trigger a comparison straight away:

- The peer itself wakes up.
- A fellow holder comes back, or a new one appears. They compare the pieces they share.

Otherwise a peer goes round its pieces one at a time, with a pause between each. That gives a steady trickle, never a burst, however much the peer holds.

Two holders first compare one hash of their list of sealed files for the piece. Only if it differs do they send the lists.

The more pieces a peer holds, the longer a round takes. With ten seconds between checks, 1,000 pieces take about three hours and 10,000 about a day. That is acceptable, because the round only has to catch what the two triggers miss. Ten seconds is a starting figure.

The round is not optional. Without it, a holder that missed the writer’s last offer stayed without the file for good on a quiet network. Measured, the round costs a peer about 0.65 MB an hour at rest, however many sites it holds. That is roughly 470 MB a month.

### What a tool does

iroh-blobs fetches a sealed file by its hash and checks it on arrival.

Iroh carries the feed on one stream in both directions. OWC takes turns between sites and keeps track of how far each holder has confirmed. iroh-blobs needs a fixed hash, so it cannot follow a growing file.

Capture fingerprints and difference sketches are not used between holders, because their files are identical. They wait until something needs them.

### What this costs

- One feed per pair, with a position per active site. Up to eight sites at a time take turns sending at most 256 KiB each. A slow peer can hold up several sites. Longer writes wait in temporary files until the holder can check and save them.
- While boards differ, a capture can have fewer copies, sometimes only the dispatcher’s. If that peer stops before it sends the capture, the others cannot recover it until the peer returns.
- Frequent changes of dispatcher can mean more, smaller sealed files and sending the same bytes again.
- Every holder parses every capture, so the parsing is done once for each holder.
- During a fast crawl, questions about the newest captures wait for the tables. At full speed, holders had tables for 77 of 4,000 captures when the archive finished, and needed two and a half minutes more. The maintainer accepted this. If it comes to matter, the parser can be made faster, or the ranking can spread the building of tables over more index holders, as section 15 sets out.
- A rule for a writer that stops, set out above. After a split, the same captures can sit in two sealed files until the shorter one is cleaned up. Cleaning up is for later.

### Still to decide

- How often a holder re-reads its own files.
- The size and age at which an open file is sealed. Fifteen minutes is the starting figure for age.
- Whether the pause should shrink with the storage a peer offers.

## 10. Computers coming and going

**Decided 17 December 2026.** If a peer disappears, its captures are copied elsewhere in time. If it was only asleep, nothing moves.

```
 holders of example.com:   (a120)   (j990)   (c771)         next in its ranking: (b202)

 j990 goes quiet            nothing moves. Its report is still up,
                            and being off some of the time was already counted.

 its report goes off        (a120) ── "you hold example.com now" ──▶ (b202)
 the board                  (b202) ◀── pulls the captures ── (a120) (c771)

 j990 comes back            (j990) compares with the others and fetches what it missed
                            (b202) checks the holders have everything it has, then lets go
```

- **A peer is here while its report is up.** That is the only clock. There is no separate wait before giving up on a peer.
- **Being asleep costs nothing.** At least three holders are kept so that one of them being off is no reason to copy anything.
- **When a holder’s report goes off the board, the ranking names another peer in its place.** The remaining holders tell it, and it pulls the piece from them.
- **Never knowingly down to one copy.** If only one holder of a site is still answering, the next peer is brought in at once, without waiting for the report to go. This is not in the first build. The board says whose reports are up, not who is answering now, so it needs a check of who is answering and a temporary holder.
- **A peer is reached by its ID.** Where iroh’s own lookup cannot find a peer, a peer asks its neighbours for the address. No address is put into a peer report.
- **A peer that comes back keeps what it had.** It catches up on what it missed and is a holder again.
- **A peer lets go of a site only when two things are true.** It is no longer one of the site’s holders, and the holders have confirmed that they hold everything it holds. Nobody ever drops the last copy.
- **A site is let go of as a whole,** never one file at a time. A peer that is still writing a site keeps it until it stops.
- **A peer leaving on purpose says so first.** It hands its sites over, then lets go.

### How long a report stays up is a network setting

It is set in hours or days. An absence longer than this costs one copy of that peer’s captures, sent to the peer that stepped in. Coming back moves almost nothing, because the peer kept its disk.

Networks differ. One that expects servers running day and night sets a short time, and reacts to a loss within hours. One whose computers run in office hours sets it long enough that a weekend away moves nothing.

The default is three days, a starting figure that covers a weekend.

A long time is safe because of the rule above. The slow clock applies only while several holders remain.

### Still to decide

- How long a peer waits after confirmation before letting go, so that a holder flickering on and off causes no copying back and forth.

## 11. Joining

**Decided 17 December 2026.** A person installs OWC, accepts or changes what it offers, and the peer starts helping by itself.

```
 (k310, new) ── opens its invitation: where the board is, and one peer to contact ──▶ (a120)
             ◀── the whole board ──
 (k310) ── posts its report: 200 GiB offered, FI, hours not known yet ──▶ the board

 now everyone sees k310
 (j990) ── "fetch /pricing for me" ──▶ (k310)                               fetching from day one
 (a120) ── "you rank high for example.com, here it is" ──▶ (k310)           filling up, gently
```

- **An invitation carries three things:** where the board is, one peer to contact, and the network’s settings.
- **The owner chooses what to offer: storage, CPU and memory.** The program suggests all three from the computer’s hardware. An owner who knows what they want can change them. A contribution that cannot be read, or that has any of storage, CPU or memory set to 0, is an error: the peer refuses to start and says what is wrong. The same error stops a running peer. If the computer cannot measure a positive share of each resource, the peer refuses to start.
- **Storage for tables is capped by the CPU and memory offered.** Building tables and answering questions need both. The ratio is not known yet. Rough guesses range from 512 MiB of memory for every 100 GiB to 512 MiB for every 10 GiB, and measuring will settle it. In the first build a holder does everything, so the cap applies to all the storage it offers. Once the jobs are split as section 15 sets out, the rest of a peer’s storage counts for the archive with no cap.
- **Joining is the consent.** A peer that joins fetches, keeps captures, builds tables and answers as the algorithm decides. There is no switch for any of these. The program says so before a person joins, and someone who does not want that does not join.
- **The peer does nothing until it has the whole board.** Then it posts its report, and from that moment it is in every ranking.
- **It fetches from day one.** Fetching needs no history, so a newcomer is useful straight away.
- **It starts holding at once, as an extra.** Holders of the sites where it ranks high hand them over at a gentle pace.
- **Nobody lets go because of a newcomer until it counts.** It counts once its usual hours have been measured for a set time. That time is a network setting, with a default of one week. Most people who try something leave again, and this way that costs the network nothing but some upload.
- **One peer is a whole network.** Creating a network is being its first peer. The second peer to join pulls a copy of everything.

### What a tool does

A newcomer compares with its first neighbours straight away and fetches what it lacks. It then knows its board has matched a neighbour’s, as section 2 sets out.

### What this costs

- Filling a newcomer costs the existing holders upload. If it leaves the next day, that was wasted. The gentle pace bounds how much.
- A newcomer’s storage relieves nobody until it counts. That is the price of not relying on a stranger.

### Still to decide

- How gently a newcomer is filled.
- The rule for how much CPU and memory a given amount of storage needs.

## 12. A site becoming popular

**Decided 17 December 2026. Revised the same day. Not in the first build.** When many people ask about one site, more peers hold it. How many is a number every peer can learn, so the extra holders come from the ranking like any others.

```
 many peers ask about example.com
 (askers) ── questions ──▶ (a120) (j990) (c771)          all three keep answering "busy"

 its holders raise copies wanted from 3 to 4
 the ranking now names four holders:     a120   j990   c771   b202
 (b202) ◀── pulls the captures ── (a120)

 the next asker tries a120, then j990 if a120 cannot answer, and so on
```

- **The first defence is already there.** When a holder is busy, the asker tries the next holder in the ranking.
- **A holder counts, for each site, how often it has to say "busy".** The board cannot do this. It shows how busy a peer is, not which site is the cause.
- **When a site has been too busy for long enough, its holders raise its copies wanted.** They keep that number next to the number of pieces, as section 6 sets out.
- **The holders are then that many peers from the ranking,** by the same rule as always. Askers find the extra holders the way they find any holder, and a restart forgets nothing.
- **When the site has been quiet for long enough, its holders lower the number.** The peer that is no longer a holder lets go as section 10 sets out.
- **Copies wanted never goes above the most holders a network allows.** A piece has at most that many, whether the reason is hours or load.
- **It is built once a measurement shows that the holders a piece already has are not enough,** not before.

Popular sites end up with more copies, which also makes them safer.

This does not help a short burst. Copying a site takes longer than ten busy minutes, so during a burst askers are told "busy, try again shortly". Each extra holder costs one more copy of the site and the upload to make it.

### The settings

How readily a network adds holders is its own choice. The network’s settings hold four plain numbers, for those who want control. The figures are starting guesses. The most holders a piece may have is set in section 6.

| Setting | Default |
|---|---|
| A site is too busy when its holders turn away more than this share of askers | 10% |
| Holders are added after a site has been too busy for | 1 hour |
| Holders added at a time | 1 |
| An extra holder lets go after the site has been quiet for | 3 days |

The desktop app can hide the last three behind three levels:

| | Sparing | Balanced | Generous |
|---|---|---|---|
| Added after too busy for | 6 hours | 1 hour | 10 minutes |
| Added at a time | 1 | 1 | 2 |
| Lets go after quiet for | 1 day | 3 days | 2 weeks |
| Favours | storage | neither | speed |

"Too busy" is measured in askers turned away because that is per site and easy to picture. How hard a computer is working is not per site.

### Still to decide

- How a site’s holders agree on copies wanted, given that it can go down as well as up.

## 13. Network settings

A network’s settings are stored as plain numbers, for those who want control. The desktop app can offer simpler choices that set several numbers at once. Everything else is decided by the algorithm and is the same in every network.

Changing which settings exist, or what one of them means, is a change to the program and raises the version. Changing the value of a setting is not. A network does that for itself, within a version.

| Setting | Default | Section |
|---|---|---|
| Fewest holders of a piece | 3 | 6 |
| Most holders of a piece | 6 | 6 |
| How long a peer report stays up | 3 days | 10 |
| How long a newcomer is measured before it counts as a holder | 1 week | 11 |
| A site is too busy when its holders turn away more than this share of askers | 10% | 12 |
| Holders are added after a site has been too busy for | 1 hour | 12 |
| Holders added at a time | 1 | 12 |
| An extra holder lets go after the site has been quiet for | 3 days | 12 |
| Most requests a second to one site, from each dispatcher | 100 | 16 |
| Page freshness target | 7 days | 18 |

### Still to decide

- Who can change a network setting once the network exists, and how the change reaches every peer.

## 14. Upgrading

**Decided 17 December 2026. Revised the same day.** Peers upgrade themselves. A peer works only with peers on its own version and treats the rest as asleep.

```
 version 13 comes out. Every peer is on 12.

 (a120) upgrades itself and restarts       it works only with peers on 13.
                                           j990 and c771 look asleep to it: still holders, asked nothing.

 (j990) (c771) upgrade a few hours later   all three are on 13 and work together again.
                                           Nothing was copied in between.

 (f400) never upgrades                     to the others it is a peer that went quiet.
                                           After the stay-up time they take over its sites.
```

- **A peer upgrades itself.** It looks for a new release, checks the signature, installs it and restarts. Its owner does nothing.
- **A peer works only with peers on its own version.** Same version means same behaviour, so nothing has to be translated between versions.
- **A peer on another version is treated as asleep.** It still counts as a holder, so nothing is copied because of it. It does not fetch, keep or answer, and the next in line takes its place for each delivery and each question, as the second [principle](../principles.md) says.
- **An upgrade moves no captures.** A peer report stays up for three days by default, and a release reaches every peer in hours.
- **A peer that never upgrades is treated like any peer that went quiet.** After the stay-up time, section 10 applies and others take over its sites. When it does upgrade, it catches up without losing its disk.
- **While a release spreads, a question may reach fewer peers.** It says so, as section 8 sets out.

### What a tool does

The desktop app is built with Tauri, which has an updater that installs signed releases. It is not set up yet. A peer that runs without the desktop app needs its own way to upgrade.

### What this costs

- Whoever signs releases can change what every peer does.
- For a few hours the network is in two halves that do not work together.
- If the parser changed, every holder rebuilds its tables after it upgrades. That is computing, not traffic.

### Still to decide

- From which moment the stay-up time runs for a peer on an older version. It keeps posting its report, so the report’s own date does not say. One candidate is the release date carried inside the newer version, which is the same on every upgraded peer.
- How a peer that runs without the desktop app upgrades itself.
- Who holds the key that signs releases.

## 15. Four jobs

**Decided 17 December 2026 as the direction. Not in the first build, where a holder does everything.** The work is split by what a computer is good at. Each job is the same ranking with its own weight.

| Job | Weighed by | Keeps |
|---|---|---|
| Fetching | Bandwidth, CPU and memory | Nothing |
| Coordinating a crawl | Bandwidth and CPU | Nothing lasting |
| Keeping the archive | Storage offered, beyond what is counted for tables | The files |
| Building tables and answering | Storage offered, as far as the CPU and memory offered can serve it | The tables |

```
 (fetchers) ── captures ──▶ (k310) coordinator       fast link, good CPU, no disk
                               │  hands out addresses, sets the pace, finds the links,
                               │  passes each capture on in one order
            ┌──────────────────┴──────────────────┐
            ▼                                     ▼
 (a120) (n400) (r880)                      (j990) (c771)
 archive holders                           index holders
 keep the files                            parse, keep the tables, answer questions
                                           drop the bytes once parsed

 (asker) ── a question ──▶ an index holder
 someone wanting the original page ──▶ an archive holder
```

Nobody is given a job by its owner. A computer with a huge disk and a small CPU ranks high for keeping the archive. A strong laptop ranks high for building tables, coordinating and fetching. A big server ranks high for all four. An owner who offers a big disk and little CPU gets an archive machine the same way, on any computer.

### Why

Measured on 17 December 2026, on one twelve-core computer:

- One writer doing everything kept about 50 captures a second across 10 sites. The aim is 1,000.
- Archiving alone ran at about 11,500 captures a second on one core, once it did not wait for the disk. That was with a 2 KB test page.
- Parsing alone ran at about 60 pages a second on one core, on saved pages with a median of 32 KB and a few very large ones.

The last two used pages of different sizes, so they do not give an exact ratio. They do show that parsing costs many times more CPU than archiving. A computer with a huge disk and a small CPU can keep far more than it can parse, and the one place every capture passes through should do only cheap work.

### What a first try showed

The archive side of the split was then tried as a throwaway: a coordinator that only checks and passes captures on, and three archive holders that confirm to disk in groups. No tables were built.

- With the 2 KB test page, all three holders kept about 5,300 captures a second. At 1,000 a second, a capture counted as kept within 58 ms.
- With the saved pages, they kept 530 to 720 a second on long runs. Those pages average 316 KB because of a few very large ones, so that is 167 to 228 MB of HTML a second. All three holders shared one busy disk.
- Confirming in groups took 35 lines. A holder made 170 to 650 confirmations for every 1,000 captures, where today it makes 4,000.

The maintainer accepted this as meeting the aim for the direction. The real build is checked at 1,000 ordinary pages a second, kept by all the archive holders.

The first real build of following was then checked that way: a writer and three holders as separate peers, with pages of 57 KB on average. All three holders kept 1,586 and 1,605 captures a second on a quiet machine, and 965 and 822 when the disk was busier. The maintainer accepted that as passing.

### The coordinator

- **It runs the crawl.** It hands out addresses, takes captures back, finds the links, sets the pace and passes each capture on to the holders in one order.
- **It keeps nothing lasting.** A crawl is disposable, and so is everything a coordinator holds.
- **Coordinators watch each other.** The one running a crawl repeats the request and how far it has got to the next two in the site’s coordinator ranking, about once a minute. After five minutes of silence the next one takes over.
- **A running coordinator keeps its crawl** even if a new peer now ranks above it. It hands over only by going quiet.
- **If all three stop at the same moment, the crawl is forgotten** and has to be asked for again. The captures already collected are safe with the archive holders.
- **It slows the crawl** when the archive holders cannot keep up.

### Archive holders and index holders

- **Archive holders keep a piece’s files.** Sections 6 and 9 describe them.
- **They confirm captures to disk in groups,** not one at a time. A capture counts as kept once the group it is in is safely on disk.
- **Index holders build the piece’s tables and answer questions about it.** They read the same files as they grow, parse them and drop the bytes.
- **The archive is the truth and the tables are derived.** Tables can be rebuilt from the archive, so losing them costs time, not captures.
- **An index holder that was away** fetches the sealed files it missed from an archive holder, parses them and drops them. What it has parsed is a list of file hashes.
- **If every index holder of a piece is gone,** questions about it wait until new ones have rebuilt the tables.

### What this changes elsewhere

- **Section 6.** The fewest holders is about archive holders, because it is about not losing captures. Reaching a piece at all hours is about index holders, because they answer.
- **Section 7.** The coordinator takes the place of the holder running the crawl.
- **Section 8.** A question goes to index holders. A request for an original page goes to archive holders.
- **Section 12.** A busy site gets more index holders, not more copies of the archive.

### What this costs

- Each capture travels to more peers.
- Rebuilding lost tables takes computing and a copy of the files.
- There are four jobs to reason about where there were two.

### Still to decide

- How many index holders a piece has.
- Which tables an index holder keeps. On 125 saved pages the tables took 4.2 times the bytes of the archive, and 3.3 times without the one largest page. The table of page elements was 88% of that. So an index holder needs more storage than an archive holder, not less, unless that table is built some other way.
- Whether the coordinator sends each capture to every holder, or holders pass it along. In the first try it sent everything three times, which was its largest cost.
- Whether the coordinator compresses each capture once, so that holders only append. In the first try every holder compressed every capture itself.
- What a holder does after it stops in the middle of a group.
- How a fetcher learns that its capture was not kept.
- How bandwidth and CPU become one weight.

## 16. The frontier

**Decided 17 December 2026. Its smallest form is in the first build.** The network keeps one frontier: the addresses it still means to fetch. A crawl is a want registered with it.

```
 (Maya’s peer) ── "I want example.com/*, up to 10,000 pages" ──▶ (k310) dispatcher of example.com

 (k310) keeps example.com’s part of the frontier
    │  hands out addresses at the site’s pace ──▶ fetchers ──▶ example.com
    │  takes the captures back and writes them for the site’s holders
    │  finds a link to other.org/page
    └── "other.org/page, for Maya’s want" ──▶ (m220) dispatcher of other.org
```

A fetcher learns only the addresses it was given. A dispatcher learns the wants for its site.

- **The frontier covers the whole network and is kept site by site.** Each site’s part is kept by one peer, the site’s dispatcher. Any peer can work out who that is from the ranking.
- **A crawl is a want:** addresses or a pattern, how deep, how fresh and how many. Any peer can register one. It goes to the dispatcher of the site it starts on.
- **A link to another site is handed to that site’s dispatcher.** So a crawl can follow links across sites, and no peer fetches a site that is not its own to pace.
- **It is working memory only.** A dispatcher holds the addresses still to fetch for open wants, and what it has handed out for them. When a want is done, its entries go. The lasting memory is the named wants and the captures, never the queue. A want has its own WARC metadata record, separate from the captures.
- **One place sets a site’s pace.** Every fetch of a site goes through its dispatcher, and a fetcher takes addresses for a site only from the peer its own board names as the dispatcher. The limit covers the whole network while the boards agree on the dispatcher.
- **A want can say how fresh it needs a page.** If a capture that recent already exists, the fetch is skipped.
- **A capture does not belong to a crawl.** It says that this address was fetched on this date. Status counts captures at the starting site that match the pattern between the start and the end.
- **The dispatcher is the coordinator of section 15, given a working memory.** It writes for the site according to its own board.

### The first build

Settled on 17 December 2026 from a study of how established crawlers split and pace a frontier (Mercator, UbiCrawler, BUbiNG, Heritrix, StormCrawler and the URL Frontier work), and of what `main` already has.

- **The dispatcher is the first holder in the site’s ranking.** It already writes for the site, so no capture travels an extra step. A dispatcher ranked by bandwidth and CPU, as section 15 has it, comes when a measurement asks for it.
- **Sealing a file does not end a want.** The holders stay on the feed between files. The queue stays with the dispatcher and is not sent over the feed.
- **One queue for a site, shared by every want.** It is an SQLite file on the dispatcher, as `main` keeps one for each crawl today. An address wanted by two wants is fetched once.
- **Only a matching address costs a place in the want.** The dispatcher fetches a starting page outside the pattern for its links without keeping it. If the start is flagged and the pattern has a wildcard, the dispatcher also tries the starting host’s front page once, before following links. The same rule applies there. Both requests take their turn at the site’s pace. A link handed to another dispatcher is not a new start.
- **A fetcher borrows one address at a time,** and returns the signed capture and the links it found. If the stream fails or the reply does not come before the deadline, the dispatcher gives the loan up and fetches the address itself at the next free place. A reply after that is not read, the fetcher stops work on the loan when its stream is closed, and the address costs one place in the want. The deadline is the dispatcher’s own limits for a fetch, lookup plus response, and waiting for a place at the fetcher counts inside it. A lost loan is not lent to another fetcher, so it always ends.
- **Each dispatcher limits how many requests a site gets in any one second.** The number is a network setting, and its default is 100. The limit is counted at the site and not at the dispatcher, because requests travel for different lengths of time and can bunch up on arrival. So a site has that many places. A request takes one when its address is lent, and gives it back a second after its answer has come back. Starts are spread evenly as well. The backing off that `main` already does when a site slows down or says to wait stays, so a site that cannot take that pace is slowed down for. The first form of the frontier sent one request at a time, a second apart, and was ten times slower than `main` on one big site for that reason alone. On `main` every fetching peer keeps its own gap, so the load on a site grows with the number of peers.
- **A link to another site is handed over with one credit from the want’s budget, and goes one step.** Budget is taken off before it is handed over, so it is never spent twice.
- **A peer can lend addresses as soon as its own board names it the site’s dispatcher.** This applies both when it starts and when it takes over. It does not wait for the previous dispatcher’s loans to expire or its connection to close. Before writing its first capture it seals any copy it was following. A holder that names a different dispatcher can refuse the new file without stopping the crawl.
- **A peer has at most four connection attempts outstanding, and at most one to any one peer.** The rest wait in turn, and waiting does not use up a deadline. Without this, asking for 1,000 sites at once swamped the asking peer’s own connections. A want that cannot be registered is reported when that happens.

Left for later: freshness, a standby that follows the dispatcher’s queue, a pace for each host inside a site, and robots rules. `main` does not read robots rules today, so the first build is run against test sites only.

### What running the pace showed

One site of 1,000 pages and ten peers, in the test world. Five rounds each, medians, measured by an evaluator that built none of it.

| | `main` | Pace of 10 | Pace of 100 |
|---|---:|---:|---:|
| Seconds from the first request until every page is on three peers | 108 | 102 | 12 |
| The same, counted from a fresh start | 108 | 216 | 126 |
| MB sent by all peers | 2,186 | 77 | 67 |
| Most requests the site got in any one second | 10 | 10 | 91 |

- **No second went over the pace** in any round.
- **The first request took about 114 seconds after a fresh start in these rounds.** The dispatcher then waited two minutes from startup, part of which passed before the want arrived. We removed that wait on 19 December 2026.
- **At a pace of 100, tables trail the copies.** The slowest holder had about 420 captures still to index when the last copy landed, and caught up in about 8 seconds.
- **With 1,000 small sites, every round kept all 1,000 captures.** `main` kept a median of 615 and completed no round.
- **With 50 peers and 200 pages, all eight rounds that started completed.** `main` completed none and left pages unvisited. The machine was heavily loaded in these rounds, so the rates are less sure than on the big site.

### What the wait did

On 18 and 19 December 2026 we compared the two-minute wait (plus one second when the dispatcher changed) with no wait. Ten peers, one site of 1,000 pages, 100 requests a second. Three rounds of each case with each rule, no trials replaced.

| | With the wait | Without the wait |
|---|---:|---:|
| Fresh start: seconds from a want to the first request, median | 118.4 | 0.04 |
| Network cut with two dispatchers: most requests in any one second | 180 | 91 |
| Same cut: seconds above 100 requests a second, median | 4.5 | 0 |
| Same cut: seconds above 100 requests a second, worst | 6.8 | 0 |

Both dispatchers waited the same two minutes and then fetched together. Without the wait, the two bursts happened to fall about 109 seconds apart. That does not show the pace holds when both dispatchers fetch at once. In every cut, with or without the wait, the site served every page twice.

### What this replaces

- One crawl per site at a time. A site has one queue that serves many wants.
- The question of whether a crawl’s name carries its site.
- The peer that was asked doing the collecting itself.

### What this costs

- **A limit across sites is approximate.** Each site’s part is given a share of a want’s budget.
- **Dispatchers of popular sites get the most work.**
- **A want that goes deep across sites can queue a lot** before its budget ends.
- **Once a want is done, nothing says who asked for a fetch.**
- **A site can see duplicate requests and more than its set pace.** Each dispatcher keeps the pace by itself. The site can get the full pace once for each group of peers that names its own dispatcher, for as long as the groups stay apart. There is no fixed bound on the total. Even after a change, requests the previous dispatcher lent out can still arrive.

### Still to decide

- Whether robots rules are read, and with which library.
- How a want’s budget is shared between sites.
- Whether a site’s pace also follows what the site itself says, such as its robots rules.
- Whether the pace is for a site or for each host inside it.
- When the link between a capture and a crawl is removed from the tables.

## 17. Contributing to a site

**Agreed as the direction on 19 December 2026. Not built.** A peer contributes to the sites its owner picks. The ranking for a site then runs over the peers that contribute to it, not over the whole board.

```
 one network, one board
 (Maya’s fleet) contributes to wikipedia.org and example.com

 keeping wikipedia.org    the ranking over the peers that contribute to it ──▶ (a120) (j990) (c771)
 Maya asks a question     it goes to holders of the sites she contributes to, and to her own fleet
 (b202) contributes to neither. It holds none of it and cannot ask about it.
                          It can see that both sites exist and how many peers contribute to each
```

Every peer learns that a site exists and how many peers contribute to it. Nobody outside a fleet learns about the crawls it keeps to itself. Whether others can see which sites a fleet contributes to depends on how a peer report names them, which is not decided.

- **An owner sets what the peer offers and which sites it contributes to.** The algorithm decides what the peer does for those sites: fetching, dispatching, keeping and answering. There are still no roles and no switches.
- **The site is the only unit.** A peer contributes to one site or to many. There is no named group of sites above a site. One can be added if it is ever needed.
- **A site has one set of contributors,** however each of them came to it. Its holders, its dispatcher and its fetchers are named by the ranking from among them.
- **A peer is in one network.** Nothing here crosses networks.
- **A new contributor is useful at once.** It fetches straight away and counts as a holder later, as section 11 sets out.
- **A peer can ask about the sites it contributes to and about its own fleet’s crawls.** A question that names no site covers those, not everything the network holds.
- **Anyone in the network can see which sites exist,** and for each how much has been collected and how many peers contribute to it.
- **A crawl started by hand stays on the fleet that started it.** It is copied to other peers only if the network’s settings say so.
- **A site with few contributors is less safe.** With fewer contributors than the fewest holders, the ranking takes the contributors there are, as section 6 does for a small network. That is accepted.
- **A public network is an ordinary network whose invitation has been published.** It needs no code of its own.

### Why

- **It gives a reason to contribute.** A peer gets a site’s data by helping to carry it.
- **A question that names no site reaches fewer peers.** It goes to the holders of the sites the asker contributes to, where section 8 sends it to every peer on the board.

### What this changes elsewhere

- **"What we hold to".** An owner also picks sites, where today an owner sets only what the peer offers. The third [principle](../principles.md), on when data is durable, is then only as strong as a site’s contributors: a site that one fleet contributes to can be lost with that fleet.
- **Sections 5 and 6.** The ranking for a site runs over its contributors, not over every peer on the board.
- **Section 8.** A question that names no site goes to the holders of the sites the asker contributes to and to its own fleet, not to every peer on the board.
- **Section 10.** "Never knowingly down to one copy" cannot hold for a site with one contributor.
- **Section 11.** A newcomer is in the rankings of the sites it contributes to, not in every ranking. The second peer to join copies the sites it contributes to, not everything.
- **Section 12.** Extra holders for a busy site come from its contributors.
- **Sections 7, 9 and 16.** A crawl started by hand is dispatched, kept and answered inside the fleet that started it, not by the site’s dispatcher and holders. How that works is not decided.

### What this costs

- If a peer report names a peer’s sites in the clear, everyone in the network can see which sites a fleet contributes to.
- A site that only one fleet cares about has copies on that fleet alone.
- Someone who wants 5,000 sites contributes to 5,000 sites.

### Still to decide

- How a peer report names the sites a peer contributes to, when there are thousands of them.
- Where the list of every site comes from. Today nobody holds one, as section 8 says.
- What else a site shows to everyone: countries, usual hours, disk and compute used, and how fresh it is.
- What happens to a site’s copies when its contributors leave.
- Who may register a want for a site, how a crawl started by hand is kept inside one fleet, and how it fits beside section 18.

## 18. How often a page is fetched

**Agreed as the direction on 19 December 2026. Not built.** A network collects the sites its peers contribute to without being asked. One network setting, the page freshness target, says how old the newest capture of an address may get before the network fetches it again.

```
 small site, 100 pages   ▮ all fetched ........ 7 days ........ ▮ all fetched ........
 wikipedia.org           ▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮  always on its oldest page
```

The second line is a site with more pages than its pace can fetch in seven days.

- **An address is due again when the newest capture in which the site answered is as old as the page freshness target.** An answer is the page itself, a redirect or "not found". The network’s own collecting does not fetch the address again before then.
- **The target applies to every address the network has captured or found a link to,** whether or not it is a page in the glossary’s sense.
- **The dispatcher fetches what is due, oldest first, at the site’s pace.** There are no runs, so nothing has to finish and nothing waits in between.
- **It is a target and not a promise.** How fresh a site really is depends on how many pages it has and on its pace.
- **The target is a network setting, the same for every site.** Its default is seven days. A target for each site would need someone to decide it for each site.
- **What is due is a question over the captures a site’s holders keep.** No list of it is kept.

### An address that is not found

An address is visited for one of two reasons. A page of the site links to it now, or the network remembers it from before.

- **Linked now** means the address appears in the newest capture of some page. It is visited at the target, whatever it answered last time.
- **Remembered only** means no page’s newest capture links to it any more. It is visited at the target while it answers. Each time in a row that it answers "not found", the wait doubles.
- **An address moves between the two by itself.** When the last page that linked to it drops the link or disappears, it is remembered only. When a page links to it again, it is back at the target.
- **Only "not found" counts:** the answers 404 and 410. A timeout or a server error is the site’s trouble and not the page’s. Such an attempt is not an answer, so the address stays due, and the dispatcher slows down for the site as section 16 sets out.
- **Nothing is dropped and nothing is counted.** Every attempt is a capture, so how often an address was not found is read from its own history.

With a target of 7 days, a remembered address waits like this:

| Not found, in a row | Next try after |
|---:|---|
| 1 | 14 days |
| 2 | 28 days |
| 3 | 56 days |
| 5 | 224 days |
| 8 | about 5 years |

### What this changes elsewhere

- **Section 7.** A site’s history is built by the schedule, not by people asking again.
- **Section 16.** The frontier holds what is due for the sites a network collects, not only the addresses of open wants. How a want, and the freshness it may ask for, fits beside the target is not decided.

### What this costs

- Every visit adds a capture, so a site’s history grows even when its pages do not change.
- A site with more pages than its pace can fetch within the target is never as fresh as the target says.
- A broken link that stays on a site is tried every time the target comes round.

### Still to decide

- How soon an address is tried again after an attempt that got no answer.
- How a page that has not changed is kept, so that the same bytes are not stored again.
- What stops a site that never ends, such as a calendar, from crowding out its older pages.
- Whether the target later varies by page: sooner for a page that changed last time, later for one that did not.
