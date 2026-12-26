# Board and ranking

OWC ranks peers separately for five jobs: Archive, Index, Dispatch, Fetch and Contact. The archive and index share a site’s segments. Dispatch covers the whole site. Fetch ranks peers for each address, and Contact for each invitation. Section 12 is open and sections 17 and 18 are proposals. See [Running a peer](../running-a-peer.md) for instructions and the [glossary](../glossary.md) for terms.

The aim is for every peer to compute the same ranking from the same board. A peer then knows which peers should fetch, keep or answer something without asking around, and without a record of who was chosen.

## What we hold to

These were settled with the maintainer. Nothing that goes against one of them is built without asking him first.

- **The three [principles](../principles.md) come first.** Nothing circumvents the ranking. A failure falls back onto the next in the ranking. Data is durable when the next rank has saved it.
- **One peer is a whole network.** Nothing is special for small networks.
- **The algorithm decides what a peer does.** An owner sets what the peer offers: storage, CPU and memory. Owners do not select jobs. Section 17 would add the sites the peer contributes to.
- **Joining is the consent.**
- **Every peer computes the same answer from the same board.** Wherever it can be, a decision is worked out from the board and nothing else.
- **Nothing records who was chosen, and the network depends on nothing outside its peers.**
- **The program asks the ranking one question for each job.** Who keeps a site’s files, who keeps its tables, who dispatches it and who fetches for it are separate questions, and a peer can do each job without the others. Changing who does what is then a change to the ranking, released as a version. Most work on OWC is on the board and the ranking: watching real networks, putting the facts the ranking needs on the board and improving the ranking. Anything else is the exception.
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

**Found on 19 December 2026 by reading the code.** All seven places now follow the [principles](../principles.md).

| Where | What the program does | What the maintainer has said |
|---|---|---|
| Peers on another version | **Fixed.** They keep their places. Crawls, links, deliveries and questions try the next holder when a version differs. The returning holder catches up without a stand-in | Such a peer stays in the ranking as a holder that does not answer. That is a failure, so the next in line takes its place for each delivery and each question, and it catches up once it has upgraded. A version difference alone moves no data. Decided 19 December 2026. Leaving such peers out of the ranking was considered first and not taken: every site with a holder that had not upgraded yet would have been copied to a stand-in and deleted again |
| A question about everything | **Fixed.** The asker asks the ranking which peers to contact. The asker sends one view of the indexers to everyone answering | The ranking expects replies from peers that report index data, including those that are off. Section 8 covers older reports and an empty network. The ranking uses [no-answer notes](#no-answer-notes) to decide which peers to try now. For each segment, a ready indexer answers first if one can. Revised 25 December 2026 |
| A writer that stops in an open chunk | **Fixed.** The next archiver seals its own copy. Dispatchers resume unfinished crawls separately | Any holder with extra captures, the writer included, sets them aside in a chunk of its own and passes them on. Decided 19 December 2026, and for the writer 25 December 2026 |
| Which holder answers a question | **Fixed.** The asker tries holders in ranking order, including itself only in turn | If a holder is busy, unreachable or cannot answer, try the next. Decided 19 December 2026 |
| Whether a holder may answer for a site | **Fixed.** A holder answers with what it holds and says what that covers, even just after restarting | If it has none of the site’s files, try the next holder. Decided 19 December 2026 |
| Which holder a holder catches up from | **Fixed.** A holder starts at the top of the ranking, not at a different place each round | The first holder the ranking names other than itself. If the transfer fails, the next. Decided 19 December 2026 |
| A board that names no holder | **Fixed.** A collection question fails rather than reading outside the ranking | A peer whose contribution cannot be read, or has any of storage, CPU or memory set to 0, refuses to start and says what is wrong. Every running peer then offers storage, CPU and memory, the ranking names at least that peer, and nothing is read outside the ranking. Decided 19 December 2026 |

Five rows follow from the second [principle](../principles.md), a failure falls back onto the next in the ranking: peers on another version, a writer that stops, which holder answers, whether a holder may answer, and which holder a holder catches up from. The rows on a question about everything and on a board that names no holder follow from the first: the ranking is asked, and what it needs is on the board. The second principle also settles four more things that were open:

- **Try the next holder in the ranking.** If none confirms a second copy of a capture or crawl, collection carries on with the first copy.
- **A holder whose disk is full.** Refusing a file is a failure, and the next peer the ranking names takes it.
- **A link to another site whose dispatcher does not answer.** The next dispatcher in that site’s ranking takes the link.
- **A question that loses a peer part-way.** That part goes to the next holder the ranking names. Whether the query library can do this without starting the question again has not been measured.

**Section 6 is settled.** The ranking names the site’s root archivers from the board. They keep the number of segments, not a list of who holds them. The ranking names the holders of each segment.

**Section 12 is still open.** It proposes that indexers count refusals for each site and raise the copies wanted from that count. The board does not carry it, so the first [principle](../principles.md) puts that proposal in question.

The dispatcher tries fetchers in Fetch ranking order for each address. Fetchers keep nothing. A displaced holder keeps its segment until the current holders confirm they have the data. That is a move in progress, not an exception to the ranking.

## 1. Facts a peer could announce

These are candidates for the peer report, not a proposal to collect everything.

- **Changes** is how often the fact moves. A fact every peer must agree on has to move slowly.
- **Others can check** says whether another peer can observe the fact for itself, or has to take the peer’s word.

[Peer reports](../running-a-peer.md#read-the-board) include storage, CPU and memory offered, OWC usage, fleet ID, IP country when known, software version, connection and disk level. Section 2 explains when reports are posted and renewed. The tables below also include ideas that are not in the report.

### Capacity

| ID | Fact | What it could tell an algorithm | Changes | Others can check |
|---|---|---|---|---|
| C1 | Storage offered | How much storage counts towards Archive and Index | Rarely | Partly: a full peer refuses |
| C2 | Bytes stored | How much it already carries | Hourly | No |
| C15 | A **sketch** of the archive segments it holds | How much data the network holds, however many copies there are | Hourly | No |
| C3 | Bytes stored by kind: originals, copies of sealed chunks, parsed parts, crawl records | What is filling it | Hourly | No |
| C4 | CPU contributed | How much fetching, parsing and SQL it can run | Rarely | No |
| C5 | Memory contributed | The largest capture or query it can take | Rarely | No |
| C6 | Capacity: total cores, memory and filesystem space | The size of the computer behind the contribution | Rarely | No |
| C7 | Measured parsing speed | Cores differ, so who builds tables fastest | Rarely | Yes, by timing its work |
| C8 | Measured read speed of the disk. On the board only as a [disk level](#the-disk-level), fast or slow | Who answers SQL fastest | Rarely | Partly, by timing replies |
| C9 | Measured upload speed | How long a copy or a repair takes | Daily | Yes, by timing a transfer |
| C10 | Measured download speed | How fast it can fill up or catch up | Daily | Yes, by timing a transfer |
| C11 | How it reaches its neighbours: directly, through a relay or a mix. On the board as a [steady connection](#the-steady-connection) | Relayed transfers are usually slower and use someone else’s relay | Daily at most | Partly, by connecting |
| C12 | Metered connection, and allowance left this month | Whether to send it repair traffic | Daily | No |
| C13 | Jobs a peer would accept | Which kinds of work to offer it | Rarely | Partly: it refuses other work |
| C14 | Free work slots and queue length | Whom to ask this second | Seconds | Yes: it answers that it is busy |

#### The disk level

**Decided 25 December 2026.** On a hard disk, questions took 6 to 40 times as long as on a fast disk. SD cards and network drives were at most 4 times slower, too little for a level of their own. So there are two levels, fast and slow.

- **The test.** The peer reads 64 random blocks of 4 KiB, spread over all its archive and table files, past the system’s cache, for at most 0.4 seconds. It takes the mean time of a read. It does this five times, a second apart, and keeps the lowest mean. A computer that is busy for a moment then still counts as fast.
- **It writes nothing and reads only files that haven’t changed for a day.** A file written a moment ago is answered by a cache in the drive or in the computer that runs a virtual machine.
- **It needs 1 GiB of such files.** Until then the level is unknown. Little data is answered quickly from any disk.
- **One is due** if the peer has never tested, if the file system under the folder has changed, or after 30 days. The peer looks a minute after it starts, so it holds up nothing, and then every hour.
- **There are two borders.** A disk is slow from 3 ms, and a slow one is fast again only under 1.5 ms. With a single border a disk close to it would change its level again and again.
- **The level changes only when tests on three different days agree.** If one gives another level, the next follows on the next day. A test that agrees with the present level ends that. A level from another file system doesn’t count, so there the first test decides.
- **A failed test changes nothing** and goes into the log. A result counts only once it is saved. If it can’t be saved, the peer tests again the next day. A peer without a level says nothing about its disk and counts as fast.

`disk-level.json` holds the level, the day of the last test, how many tests in a row gave the other level, and the number the system gives the file system.

Two other ways were tried on a virtual machine. Each figure is the lowest of five rounds:

| What is measured | At rest | While 3 GB files are copied | Limited to 120 reads a second |
|---|---:|---:|---:|
| Median, from a file of 32 MiB just written | 0.03 ms | 0.03 ms | 0.04 to 0.05 ms |
| Median, from older files | 0.22 to 0.40 ms | 0.23 to 0.25 ms | 0.26 to 0.27 ms |
| Mean, from older files | 0.24 to 0.27 ms | 0.25 to 0.28 ms | 7.6 to 8.2 ms |

A limited disk answers about 12 reads at once and then waits a tenth of a second. The median misses those waits. No real hard disk has been tried, and neither has macOS.

### Reliability

| ID | Fact | What it could tell an algorithm | Changes | Others can check |
|---|---|---|---|---|
| R1 | Running since | Peers that have run for long tend to keep running | On start | Partly: others can note when they first reached it |
| R2 | First seen in this network | Don’t lean on a newcomer yet | Never | Yes: others saw its fleet binding arrive |
| R3 | Share of time on over 7 days and 30 days. On the board only as a **reliability step** from 0 to 3 | Who keeps the data first | Daily at most | Partly, by contacting it now and then |
| R4 | Hours of the day it usually runs | Choose holders whose hours cover each other | Weekly | Partly, as for R3 |
| R5 | Restarts and crashes in the last week | A flaky computer | Daily | No |
| R6 | Laptop or always-on; battery or mains | How likely it is to stop soon | On change | No |
| R7 | Planned absence: back at a given time, taking no new work, or leaving for good | Wait instead of repairing, or hand its files on first | On event | Leaving for good: yes, by offering no storage. The rest: no |
| R8 | CPU busy over the last 24 hours | A smaller share of work for a busy peer | Daily | No |
| R9 | CPU busy over the last 30 minutes | Which copy to query now | Minutes | Partly, by timing replies |
| R10 | Memory in use | Whether a large capture or query fits now | Minutes | No |
| R11 | Last full check of its own files, and damage found | Whether a stored file is still readable | Weekly | Yes, by asking for a file and checking its hash |
| R12 | Disk warnings and recent write errors | Move files away before the disk fails | On event | No |
| R13 | Transfers finished and failed, requests refused as busy, usual reply time | Whether it does the work it accepts | Daily | Yes: the peers it worked with saw the same events |
| R14 | Clock offset | How far to trust its timestamps | Daily | Yes, by comparing clocks |
| R15 | Software version | Which behaviour to expect | On upgrade | No |
| R16 | Parser version | Who can build or answer for which parsed index | On upgrade | Yes: it refuses a capture for another version |

#### The uptime record

Each peer keeps its own [uptime record](../glossary.md) for R3. Only its owner sees it. The board shows a single number worked out from it, the [reliability step](#the-reliability-step).

- **It starts when the peer creates or joins the network**, even if it is first run later. Earlier time counts as neither on nor off. An existing peer starts its record when it upgrades. A peer that joins another network gets a new folder and so a new record. A peer in solo mode keeps none.
- **Once a minute the peer checks whether it is on.** It is on if its home relay is connected or a neighbour has an active connection. Iroh drops a connection that has been silent for about 30 seconds. The check sends no traffic of its own.
- **With `OWC_DIRECT_ONLY=1` only a neighbour counts.** A peer alone there counts as off, even if it has internet. We accept that.
- **Sleep counts as off.** The peer uses a clock that ignores corrections and keeps running during sleep. More than two minutes between two checks is off. A sleep shorter than that can count as on.
- **The clock check gives the time off its length.** The peer keeps the difference it measured, even one small enough to allow. Correcting the clock by a few minutes then adds no time off. Each start keeps its own gap, with its length by the computer’s clock and whether it was an update. Until the time is confirmed, new time waits in the file and the peer gives no uptime at all, so an old figure is never taken for a new one.
- **Two confirmed times fix the total.** If the peer started several times between them, any difference from the computer’s clock goes to the latest gap that was not an update, then to the earlier ones. The total is then right. If someone also corrected the clock in between, time off can end up in the wrong one of those gaps.
- **Before the first confirmed time the computer’s clock has to do.** A clock that is wrong but left alone does no harm. If it is corrected while the peer is off, before the peer has saved a confirmed time, the correction counts as time off or hides some. Nothing on the computer can tell the two apart.
- **A restart for an update counts as on for up to two minutes.** The peer recognises one by its new version. A longer one is off in full, and so is any other restart.
- **It is saved at every start, every five minutes and on a clean stop**, which includes stopping for an update. After a crash, the time since the last save counts as off.
- **A damaged file is set aside and the record starts again.** A file that cannot be read, for example because of its permissions, is left as it is. The peer then shows no uptime and saves none until a restart can read it.

`uptime.json` holds the last 30 days as a list of stretches in order, in seconds. A positive number is time on and a negative one is time off. Beside it are when the record began, up to when it is confirmed, the computer’s clock at the last check, the starts still waiting for a confirmed time, the version that wrote it and the present step. A hash is saved with them to show damage. Two neighbouring stretches of under a minute are joined to the ones beside them, which keeps the totals and moves time by less than a minute. A computer that sleeps twice a day has about 120 stretches, under 1 KiB. If the internet came and went every minute for 30 days, the file would be about 150 KiB. What waits for a confirmed time is limited to 5,000 entries. Beyond that the oldest are joined: their totals stay right, but not the order within them, and an update among them counts as off. The file then always stays small enough to read back.

#### The reliability step

**Decided 25 December 2026**, after simulating a family, a university, a company and a public network. Each peer works out its own step once for every 24 hours in its record.

| Step | Goes up to it when on for at least | And in the last 7 days at least | Leaves it when on for less than |
|---:|---:|---:|---:|
| 3 | 95% | 95% of 168 hours, about 160 | 85% |
| 2 | 55% | 55%, about 92 hours | 45% |
| 1 | 25% | 25%, 42 hours | 15% |
| 0 | – | – | – |

- **Both periods count.** The share must reach the line over the last 7 days and over the last 30 days. Both start when the peer joins.
- **A newcomer starts at step 1,** level with a laptop. One that is always on reaches step 2 after 4 days and step 3 after 7.
- **A bad weekend moves nothing.** A step goes down only if at least 5 of the last 30 days were below the line for leaving it.
- **It goes out with the next renewal and causes no report of its own,** with one exception. A peer that starts again posts its last step first, because it can’t check the time off before its clock is confirmed. If the step turns out to be lower, it renews its report once, at once.
- **An old step doesn’t outlive what it was based on.** If the clock has not been confirmed for a day of running, or the record has not been readable for a day, the peer leaves the step out. That counts as step 1.

#### The steady connection

**Decided 25 December 2026.** The rankings give a peer with direct connections a little more weight, so the fact must not come and go.

- **Once a minute the peer looks at its neighbours,** together with the check for its uptime record. If it reaches at least 90% of them directly, that counts as direct. If it reaches 10% or fewer directly, that counts as relayed. Anything between is mixed.
- **It notes the answer once an hour, at half past,** and keeps it for seven days: relayed as 0, mixed as 1 and direct as 2. An hour in which it was off or had no neighbour then gives nothing.
- **Once a day it works out the mean** if it has at least 24 such hours. The value it reports goes up when the mean is at least 0.75 above it and down when it is at least 0.75 below. It starts at mixed.
- **With fewer than 24 such hours in the last seven days the report says nothing.** The rankings count that as mixed, and people see that it is not known yet. A computer that is on for three hours a day stays there.
- **It goes out with a renewal and causes no report of its own.** A restart keeps it, because it is saved in `uptime.json`. If that record is lost or can’t be read, the connection is not known. The peer never takes the value from an older report.

There is one field, not two. The word on the board used to sum up the last hours. A second, steady field would have shown people two answers that can differ. What people see stays true, but it now describes a week. `owc status` shows each neighbour as it is now.

### What it holds now
Use `owc status` to check the local peer. Not everything it shows is posted on the board.

| ID | Fact | What it could tell an algorithm | Changes | Others can check |
|---|---|---|---|---|
| H1 | Counts of sealed chunks, parsed parts, captures and sites | The rough size of what it holds | Hourly | No |
| H2 | One fingerprint over everything it holds | Two peers that should hold the same files compare in one message | On each change | Yes, by spot checks |
| H3 | A capture fingerprint per site | Find the site that differs without listing files | On each change | Yes, by spot checks |
| H4 | Share of the files it should hold that it has | Don’t count a peer that is still filling up as a copy | Hourly | Yes, by asking for files |
| H5 | Compact summary of the sites it holds | Find copies nobody expected | Daily | Yes, by asking |
| H6 | Newest and oldest capture per site | Who has the latest, and where a site’s history sits | On each change | Yes, by asking |
| H7 | Captures saved but not yet in its tables | Whether its SQL answers are behind | Minutes | Yes, by asking for a capture |
| H8 | Parser versions it has tables for | Who can answer under which parser | On upgrade | Yes, by asking |
| H9 | Parsed parts warm in memory | Which copy answers fastest now | Seconds | Partly, by timing replies |
| H10 | Its most-queried sites | Which sites to copy more widely | Daily | No |
| H11 | Latest agreed deletion of pages it has applied | Whether it might still serve deleted pages | On event | Partly, by asking for a deleted page |
| H12 | Sites it is fetching, waiting on or refused by | Whose turn it is to fetch, and who can’t | Minutes | Partly: it declines the work |

### Who it is and what it will do

| ID | Fact | What it could tell an algorithm | Changes | Others can check |
|---|---|---|---|---|
| W1 | Peer ID and fleet ID | Copies within one fleet fail together | Never | Yes: the fleet binding is signed |
| W2 | IP country | Spread copies; fetch from where a page is served | When its network changes | Partly, from its addresses |
| W3 | Network operator | Sites block some operators, and one operator’s outage takes its peers together | When its network changes | Partly, from its addresses |
| W4 | Home or data-centre address | Sites treat them differently, and home peers sleep | Rarely | Partly, from its addresses |
| W5 | Shares a public address with another peer | Same building, same power cut | When its network changes | Partly, from its addresses |
| W6 | Windows, macOS or Linux | One fault can stop one platform, so mix holders | Never | No |
| W7 | Can render pages in a browser; has IPv6 | Which fetching it can do. Rendering is on the board: a [complete peer](../glossary.md) says so in its report, and only such peers dispatch or fetch | At start-up | Yes, by the result |
| W8 | Content it won’t hold | Leave it out for those files | Rarely | Yes: it refuses |
| W9 | Sites its owner asks about | Put files near the people who query them | Weekly | No |

### Three ways to sort the list

- **How fast it changes.** If every peer must reach the same answer, the facts behind that answer have to be the same everywhere, so they must move slowly. Anything that moves in minutes can only help a peer choose for itself, from the replies it gets.
- **Whether others can check it.** Speed, reply time, reachability and whether a file is stored can be observed by the peers that deal with it. Running time, disk health and battery can only be claimed.
- **What it reveals about the owner.** Hours of running, address type and most-queried sites describe a person, not just a computer. Anything added belongs in [what others learn](../running-a-peer.md#what-others-learn).

## 2. How a peer report is posted and the board is kept

**Decided 17 December 2026, after three ways were built or run.** A peer signs its peer report and sends it to the whole network at once over [iroh-gossip](https://github.com/n0-computer/iroh-gossip). Neighbours also compare a short summary of their boards and fetch whatever differs, so a missed report is a delay and never a gap. The signing, the checks and the comparing are OWC’s own. iroh-gossip does the passing on.

### When a peer writes

- At startup, without waiting for the browser. The peer posts, renews and compares boards even if no check page is reachable. Its report says it cannot render pages until the check passes.
- When its contribution or IP country changes, or it becomes complete or stops being complete.
- When its public addresses become known to belong to a data centre. It takes that back only after ten minutes without such an answer, so an address that comes and goes causes no reports. Ten minutes is a first guess. At every start the peer works the answer out again from its addresses, so an old answer never outlives the program.
- When another peer gives it no answer, and when it finds a no-answer note about its own current renewal. [No-answer notes](#no-answer-notes) sets this out.
- When it first holds archive data or index data, or stops holding either. The peer checks both once a second. More captures or tables alone cause no report.
- When it starts or finishes copying segments it lacks as a holder. It reports which jobs it is **not ready** for. It checks this with the data it holds. A brief refusal needs no report.
- When a leaving peer hands over its last site or holds a site again.
- On a slow repeat, as proof that it is still there. Without the repeat nobody can tell an unchanged peer from a silent one.

Figures that drift, such as bytes stored, do not cause a report. They are refreshed whenever one goes out.

The reliability step, the total step, the sketch, the connection and the disk level change at a renewal and at no other time. A peer without a total renews once, early, when its board first matches a neighbour’s. Any other report repeats the last ones, because they can move data.

A peer report stays up for a set time after it was posted. After that it is off the board, unless the peer has renewed it. This release keeps reports for three days and renews them every six hours, as section 10 sets out.

A short repeat is ruled out. The facts every peer must agree on move slowly, and a short repeat from every peer would cost each of them gigabytes a month in a large network.

### How a peer report reaches everyone

```
 a fact changes
 (a120) ── its signed report ──▶ iroh-gossip ──▶ every running peer
                                                 each checks it, and keeps it if it is newer

 a link comes up, and every 30 seconds (from the lower peer ID)
 (k310) ── "here is my board digest; what is yours?" ──▶ (j990)
        ◀── a short digest ──
 the same:    both note the match
 different:   either side that may be behind asks that neighbour for newer or missing reports
```

Everyone learns a120’s facts. j990 learns which peers k310 has heard from.

- **Live.** A new report is broadcast to the whole network at once. In the test world it reached the last of 50 peers in about two seconds.
- **Repair.** Neighbours compare a short digest of their boards when a link comes up and every 30 seconds. On the periodic check, only the peer with the lower peer ID asks, carrying its own digest so both sides note a match over one connection. If a neighbour is running an earlier build that only handles the older digest request, the peer falls back to it and retries the combined check periodically. Only if the digests differ does either side ask that neighbour for missing reports; if the responder is behind, it opens its own outgoing request to pull them without triggering another comparison, and waits before retrying for the same digest if it made no progress unless the digest or fleet bindings change. A peer also compares when it learns a new fleet binding and when it wakes.
- **Groups that lost touch.** When a neighbour stops, iroh-gossip tries other peers it has heard of, but forgets one after a single failed attempt. A peer that still has a neighbour can then run out of peers to try, so groups whose only link was a peer that stopped would stay apart. Each time a peer renews its own report, it picks up to four known peers at random that are not its neighbours and whose reports are overdue or off the board. It asks them at the same time, and makes the first that answers a neighbour through iroh-gossip. One such link is enough for the groups’ boards to match again. The peer needs an address for that. iroh-gossip passes some addresses on by chance, so whenever a peer gains a neighbour it also asks for the addresses of up to eight of that neighbour’s own contacts. Of two peers that shared a neighbour, the one that linked later then usually knows the other’s address after the neighbour stops. A peer keeps up to 128 such addresses in memory.
- **A newcomer** compares with its first neighbours straight away.
- **Saved on disk.** Decided 25 December 2026. A peer saves the reports on its board at the next 30-second comparison if a peer appeared, went off the board, started leaving, finished handing over, offered storage again or changed what it holds or which jobs it is ready for. A crash can lose these changes since the last successful comparison. Other changes, including notes, are saved with them or at this peer’s next renewal. The peer takes a copy under the board lock, releases the lock and writes once. If a write fails it tries again at the next comparison. On a clean stop it ends comparisons and saves the latest board once more. On restart it checks the signatures and fleet bindings and loads the saved reports before talking to neighbours or deciding where to keep data. The peer answers `owc board` straight away. It keeps saving the board but waits for a confirmed time before expiring reports. The time and whether it was confirmed come from the same reading. Before this, peers that all restarted while another was off forgot that peer, and answers were called complete without it. A damaged file is set aside and the board starts empty. Saved reports still go off the board after the set time.

### Which report wins, and when one is off the board

- **A peer’s reports are ordered by a counter the peer keeps on disk.** The counter is signed with the report. A higher counter wins, whatever the posting times say.
- **The counter always rises.** Before the first time check succeeds, the peer adds one to its highest known counter. Once the time is confirmed, the current time in microseconds also sets a lower bound. This keeps an unchecked clock from pushing the saved counter far ahead.
- **A report’s age is judged by its signed posting time.** The reader accepts a report dated up to five minutes ahead, both from a neighbour and from its saved board. The report expires when the reader’s clock reaches the posting time plus the set time. A fast clock can therefore keep a report up for at most five minutes extra. Earlier builds of 0.1.29 refuse any report dated ahead, so peers running different builds can temporarily disagree about who is on the board.

### Checking the clock

The browser compares the computer’s time when the check page arrived with the page’s HTTP `Date` plus its `Age` in seconds, if present. A cached copy can be more than a day old. An unusable time or a difference of more than five minutes sends the browser to the next check page. A reading within five minutes clears the clock check. If only one host gives a usable time, its reading counts even if the clock is more than five minutes out. When several hosts give times outside the limit, two must agree to within five minutes to lock the peer. The browser counts hosts after redirects. If a page renders at startup but the check is inconclusive, the peer can work and says it could not check the clock. A later inconclusive check leaves a working peer working and a locked peer locked. The peer tries again within a minute.

The peer remembers the computer’s time and the steady clock reading at the last successful time check. The steady clock runs during sleep (Linux `CLOCK_BOOTTIME`, macOS `CLOCK_MONOTONIC`). If the two clocks advance together, sleep alone needs no check. A difference of more than five seconds in one step or more than a minute since the last successful check locks the peer while the browser checks again. The check also runs when a gradual correction brings a wrong clock back within five minutes. A result from before a jump cannot unlock the peer. A clock just inside the five-minute limit can drift a little beyond it before the next check.

Until it has a reading from the web, the peer dates its reports by the computer’s clock. While checking again, the peer advances the last time it had by the elapsed time. While the clock is wrong, it uses the web’s time to date reports, set the floor for the counter, name and time archive chunks and judge the age of reports both on disk and from neighbours. It never uses the web’s time to date a capture. A higher saved counter still wins. An archiver that restarts offline with a wrong clock names and seals chunks by that clock until it confirms the time, while captures keep their own dates. The clock difference stays on this computer.

### No-answer notes

**Decided 25 December 2026.** A peer that is switched off stays on the board for days, so its data stays where it is. Every task that reached it in the ranking used to wait for it again. Now the first peer to get no answer says so in its own report, and the ranking uses that.

```
 (a120) ── asks ──▶ (j990)                          no answer in time
 (a120) ── its report: "no answer from j990, renewal 41" ──▶ every running peer
                                                    j990 is now asked last
 (j990) comes back ── renewal 42 ──▶ every running peer
                                                    the note was about 41, so it no longer counts
```

- **Who keeps this?** The ranking ignores notes. A note moves no data and changes no holder, the order of the chain or when a holder can let go.
- **Who to ask first?** For work that stops at the first good reply, the ranking puts peers with a note last within each group in [section 5](#5-one-ranking). This includes starting a crawl, checking its progress, delivering a capture and asking an indexer. For Dispatch a peer ignores notes about itself. A dispatcher taking over a saved crawl checks whether a later dispatcher is running it and reads all the dispatchers’ checkpoints, including those with notes, before lending an address.
- **Who to try now?** For work that needs every reply, and for lending an address, the ranking names the peers without a note and says which it left out. Each left out counts as unanswered. It has confirmed nothing, even that a segment is empty.
- **When reading,** if every peer has a note, the ranking names them all. This applies to segment counts and questions about everything. For a question about everything a peer left out still counts in the number expected, so the answer says "2 of 3 peers answered".
- **When handing over,** a displaced peer waits for all the holders to confirm. It tries again when a note stops counting. Deleting a peer has a separate threshold in section 10. A holder with a note cannot count towards it.
- **Only silence counts.** A peer that is busy, refuses or runs another version has answered. Waiting for a local place to open a connection, sending a capture and waiting for a fetch to finish make no note. If a request gets no reply in time, the asker checks whether QUIC acknowledged that request, the peer stopped the stream or any packets came back on the connection during the wait. In any of those cases the peer keeps its connection and any work already on it. Otherwise the asker posts a note and closes the connection so the next request can reach a restarted peer. A dispatcher checks this five seconds after it lends an address. If the fetcher was silent, the page goes to the next one. If not, the dispatcher keeps waiting for the same page, however slow. A fetcher that stops after it acknowledged the address is noticed only when the connection is lost, after about 30 seconds. A connection that cannot be opened in time also counts as silence. For a pooled connection, a peer that opens the connection but does not finish the first exchange in time also counts as silent. For a direct session the asker checks whether any packets came back while the peers exchanged membership proofs.
- **A note names a renewal.** A peer signs a new renewal number at startup, when it clears a note about itself and at each routine renewal. It uses the report counter then. Other reports carry that same renewal number, even when the peer posts a note about someone else. A note counts only for the current renewal, and a peer posts one only if the board has none for it yet. A full report can leave another silent peer costing a wait.
- **A peer clears a note about itself by posting a new report.** The first time it does so at once. If it gets another within the hour, it waits a minute, then twice as long each time, up to its usual repeat. Until then the note still counts. This stops two peers that can never reach each other from answering back and forth.
- **Nothing else remembers who did not answer.** Lists of silent peers kept outside the ranking go.

Two boards can differ for a moment while a note spreads. That changes who is asked first, never where data is kept.

This follows [SWIM](https://www.cs.cornell.edu/projects/Quicksilver/public_pdfs/SWIM.pdf), where members share a suspicion and the suspected member clears it with a higher number. [memberlist](https://github.com/hashicorp/memberlist) does the same, and lowers a member’s trust in its own health each time it has to. OWC has no step that declares a peer dead. Its report going off the board does that.

### What OWC checks before keeping a report

| Check | How |
|---|---|
| Who wrote it | The peer’s signature, checked with its signed fleet binding |
| That the peer is known | A report is kept only from a peer whose fleet binding has arrived and that has no removal |
| That its date is in range | The report is at most five minutes ahead of the reader’s clock and has yet to reach its expiry time |
| That it is newer | Its counter is higher than the one held |
| That only admitted peers take part | Broadcasts travel over connections that passed admission, and a peer compares only with neighbours |

### What "matched" means

`owc board` says when this peer’s board last matched a neighbour’s. It cannot say that every peer has the same board. In a test, 49 peers agreed exactly while a fiftieth, cut off from them, held a newer report.

### What running it showed

In the test world, with real admission and five runs at each size, measured on an earlier build that compared every two seconds. Seconds, median and worst.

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
- **Comparing costs little traffic at rest once connections stay warm.** Keeping request sessions open past the 30-second check (45 seconds on the caller, 60 seconds on the responder, evicting the oldest idle session at the 128-session cap), checking from one side only, shuffling gossip views every five minutes and disabling QUIC MTU discovery cut steady-state idle traffic in a 12-peer test world from 9.2 MB an hour TX (13.3 GB a month total) to 1.3 MB an hour TX (1.9 GB a month total), while offer changes still reached every peer in about 2.5 seconds and crash detection stayed at about 32 seconds. On a mismatch, the higher-ID peer’s outgoing request connection opens on demand to pull missing reports.
- **Most of the remaining idle traffic is iroh’s five-second heartbeat.** iroh 1.7 clamps per-path QUIC keep-alives to five seconds, which costs about 0.11 MB an hour TX for each open connection. With one gossip connection and one request connection per neighbour, five neighbours have a heartbeat floor near 1.1 MB an hour TX (~1.6 GB a month total). Getting lower needs either carrying board checks on the gossip connection or lifting that clamp upstream.
- **The board is only as fast as the fleet bindings under it.** A report from a peer whose binding has not arrived yet is refused. On an overloaded machine, two runs left a newcomer short of a few bindings after 90 seconds.
- **After a quick restart, the other peers keep the peer’s previous report for about half a minute** in small networks, until their old connections to it time out. The peer stays on the board meanwhile.
- **Looking for lost peers costs at most four requests each time a peer renews its report.** With a renewal every six hours that is 16 a day for each peer, however large the network, and none while every known peer is heard from. Renewals are staggered by peer ID, so peers do not all ask at once, and the first link that forms stops the rest. Groups can stay apart for up to about 18 hours before they look, well before any report goes off the board. Asking for addresses adds one request for each new neighbour.
- **A peer holds at most 1,024 reports.** A larger network needs that raised.
- **The broadcasts disturb other messages to neighbours, and a repair of ours covers for it.** iroh-gossip stops sending neighbour-only messages to a neighbour that has sent it a repeated broadcast. So the comparison between neighbours also carries a short summary of those messages and repairs what was missed. That costs up to 3 MB an hour more for a peer at rest in a network of 50. An open change upstream fixes the cause, and the repair goes when that is released. Giving the board its own topic was tried: newcomers then took over 35 seconds, because admission timed out before a first neighbour appeared.
- **One signed report is about 1.8 KB without notes,** 350 bytes of it for the sketch. The largest possible one takes 2,156 bytes. A report holds as many no-answer notes as fit within 2,560 bytes, at least 16. One signed field holds the first eight bytes of each peer ID and its eight-byte renewal number, encoded together in Base64. An older peer can still read the report.

### Tried and set aside

| What | What running or reading it showed |
|---|---|
| Comparing with one neighbour every five minutes | Built and run. It was correct, but a change took 14 minutes to reach four peers and 29 minutes to reach ten. |
| Comparing every 30 seconds without raising the pool idle timeout | Built and run. The comparison messages fell from 0.8 MB an hour to 0.06. But all that a peer sent at rest rose, from 13 MB an hour to 29 with 50 peers, because the connection pool closed idle links after five seconds (and the server after ten), forcing a fresh QUIC handshake and MTU probe burst on every check. Raising those idle timeouts to 45 and 60 seconds solved this. |
| Raising QUIC keep-alive to 15 seconds in iroh 1.7 | Built and run on four peers. Traffic was unchanged (3.04 vs 3.03 MB an hour) because iroh 1.7 ignores per-path keep-alive values above five seconds. |
| Checking a report before passing it on, without iroh-gossip’s broadcast | Run in a study with 50 peers. It was the fastest, at 0.1 seconds, and passed no made-up report on. It needs more code of OWC’s own and used about four times the traffic for a change. |
| [iroh-docs](https://github.com/n0-computer/iroh-docs) 0.101.0 | Built and run. It sends a report’s content separately from its signed entry, and the content did not always follow. In a ten-peer run, six peers had an entry and never got its content. It also never expires anything, and needed an unreleased upstream commit to work with the libraries OWC used then. |
| [iroh-smol-kv](https://github.com/n0-computer/iroh-smol-kv) 0.5.0 | Run. It stamps each write with the system clock and stopped working when the clock was stepped back five minutes. It also re-sends everything it holds on a timer. |
| [iroh-willow](https://github.com/n0-computer/iroh-willow) | The [published crate](https://crates.io/crates/iroh-willow) is an empty placeholder. |

## 3. Peer report

The signed report identifies the peer and the time of posting. Section 2 explains how the signed counter orders reports.

| Field | What it is | Why it is included |
|---|---|---|
| Storage offered | The most storage the peer will use for OWC in this network | One of the three things an owner offers. The program suggests it from the hardware and the owner can change it |
| Holds archive | Whether the peer keeps any original captures in the archive. Temporary inputs for building tables do not count | Who to ask for original pages |
| Holds index | Whether the peer has published tables for any segment | Who to ask about the tables |
| Displaced | Whether the peer still has segments for others: archive files or tables that it keeps until the current holders have them, or tables it dropped early on a full disk. Added 25 December 2026 | Answers warn that data is moving. Such a peer is asked about everything, and about named sites |
| Not ready | The jobs the peer needs time to take on. An empty or missing field means ready for every job | Try ready peers first while keeping the same holders |
| Reliability step | A number from 0 to 3, worked out by the peer from its [uptime record](#the-reliability-step). Added 25 December 2026 | The Archive and Index rankings fill the highest step first. Dispatch counts step 3 twice. A missing step counts as step 1 |
| Total step | The peer’s estimate of the size of one copy of everything. Step 0 is one byte and each step is 10% larger. Added 25 December 2026 | [The plan](#the-plan) needs to know how much there is to place. A missing one is left out of the middle value |
| Sketch | 256 bytes worked out from the archive segments the peer holds, or held in the last three days. Added 25 December 2026 | Together the sketches on the board show how much data there is, counting each segment once. See [the plan](#the-plan) |
| Bytes stored | How much OWC has stored on the peer | With storage offered, it shows how full a peer is and whether files are spread fairly. |
| CPU and memory usage | CPU time and resident memory over measured periods | How much of its contribution the peer uses |
| Fleet ID | The peer’s fleet | Peers in one fleet tend to fail together |
| IP country | As in the glossary | Where a fetch comes from, and where copies sit |
| Data centre | Whether all the peer’s public addresses are known to belong to a data centre. Missing means not known. That covers older reports, a peer with no public address or reached only through a relay, and IPv4 and IPv6 that disagree. The report never says that an address is a home. Added 25 December 2026 | Some sites block data centres. Only the Fetch ranking uses it |
| Software version | The one version of the program | It tells others how this peer behaves. See section 4 |
| CPU and memory offered | What OWC may use on the peer. The program suggests both from the hardware and the owner can change them | How much table data a peer can serve, and how much it can dispatch and fetch at once. Rendering pages in a browser needs both |
| Connection | Whether the peer mostly reached its neighbours directly or through a relay over the last seven days, as a [steady connection](#the-steady-connection). Added 24 December 2026, steady since 25 December | It shows how much a network depends on relays. All four rankings give direct connections a little more weight. Missing counts as mixed |
| Slow disk | The [disk level](#the-disk-level): `yes` for a slow disk, `no` for a fast one. Added 25 December 2026 | The Index ranking gives a slow disk fewer tables. Missing counts as fast |
| Renders pages | Whether the peer is [complete](../glossary.md). Its browser for this release has rendered a real page since startup and the [clock check](#checking-the-clock) has left it unlocked | The Dispatch and Fetch rankings leave out a peer that does not, so the rule is on the board and nothing outside the rankings drops it |
| No-answer notes | Peers that gave this one no answer, each with its renewal number. Added 25 December 2026 | The rankings try those peers last within each group. Fetch names them separately. See [section 2](#no-answer-notes) |
| Handed over | Only a peer offering no storage can sign `handed_over`. It does so when it holds no more sites, using the same count as `owc fleet remove` | Until then a question can miss pages that only this peer has |

The original design also considered a lower storage weight above 90% full, usual running hours, CPU use and work done over 24 hours. These are not report fields. The plan leaves a fifth of every disk free instead, and the reliability step replaces running hours.

## 4. One version

**Decided 17 December 2026.** There is one version for the whole program, and the peer report carries it. Any change to something peers must agree on raises it: the report, a ranking, the parser or anything else.

- Same version means same behaviour.
- A newer peer knows what older versions did. An older peer knows only that a higher version is newer than itself.
- A peer works only with peers on its own version. It treats the rest as asleep.
- Peers can follow an upgrade within their fleet. Section 14 sets this out.

An older peer cannot tell a harmless release from a breaking one, so it treats every newer version as breaking. That is deliberate. It keeps versioning to one number, and it encourages people to upgrade.

An older peer must still be able to read a newer report. So the report only gains fields. A reader keeps the ones it doesn’t know and passes them on unchanged, so the signature still checks for the next peer.


## 5. One ranking

**Decided 17 December 2026.** There is one way to compute a ranking. A purpose changes what the ranking is computed for and what peers are weighed by. Since 24 December 2026, the Archive and Dispatch rankings also give second place to a peer from another fleet, as section 15 sets out. The Contact ranking does the same.

```
ranking(board, key, weight, second from another fleet) -> [peer ID]

    board   the peer reports that are up
    key     what the ranking is for
    weight  what peers are weighed by
    second from another fleet
            yes for Archive, Dispatch and Contact, no for Index and Fetch
    returns every peer on the board, in order, best first

choose(ranking, enough, fits = any) -> [peer ID]

    walk the ranking, taking peers that fit, until `enough` says the peers taken will do
```

`enough` can be a plain count, or a rule about the peers taken so far. Dispatch names up to three holders, and Contact up to three contacts. Archive and Index name three to six, and [the plan](#how-many-copies) works out how many. For a site’s segment count the ranking can also name as many root archivers again, in case they were displaced. Fetch keeps nothing and uses the whole order.

- A question uses one reading of the board to choose the holders, decide who to ask first and count the computers handing over pages.
- The same board and the same purpose give the same answer on every computer. Nothing inside uses the network, a clock or randomness.
- **Who keeps data** depends on [the plan](#the-plan), which uses the offers, the reliability steps, the connections, the disk levels and the total. The ranking ignores whether a peer already holds data or is ready for the job. An empty peer can receive its first copy. Handover, repair and copying use the same holders and order as before.
- **Who to ask** depends on the job. For tables the ranking leaves out peers that say they hold no index data. For original pages it does the same for archive data. It chooses a segment’s holders before applying this rule, so it never promotes a peer that is not a holder. A peer that says it still has [segments for others](../glossary.md) is asked as well, as section 8 sets out.
- If no eligible peer on the board reports the data, the ranking leaves everyone in. An older report can lack either field. The ranking keeps that peer in for the missing field because it might have data.
- **Who does the work now** comes from the same ranking. It tries peers ready for that job first, then the others. It keeps the order within each group, including no-answer notes. A named question can still reach a ready copy with a note before trying a peer that may lack the segment. A question about everything first uses the notes to decide who to contact.
- **Archive and Index.** A holder receiving an existing segment it lacks records the jobs it needs to catch up on before it saves the first copy. It recognises a missing sealed chunk on the first exchange. The feed says when it offers an existing open chunk after a change of holders. An archiver that becomes an indexer can already have the originals. It checks whether it needs to build the tables when the ranking changes. New captures on the live feed and updates to a segment already held do not count.
- Offers can come a few at a time. The peer waits for transfers to finish, then allows thirty seconds for another offer of a missing segment. A sender repeats a failed offer every ten seconds, so this covers three tries. It also lets the peer finish if the sender stops. For Index it waits for the tables as well. It saves the two answers in `copying.json` and on restart checks its tables again. It cannot know about a later offer after a quiet spell. If a comparison fails partway, an indexer remembers the hashes it didn’t get, also in `copying.json`, and isn’t ready for Index until it has them. It gives up on a hash when it no longer indexes the segment, or when the peer that listed the chunk no longer keeps it. That peer says so in a later comparison, or its report says it has nothing left for others. If it never comes back, its report goes off the board after three days. That another peer doesn’t know the chunk is never enough.
- An indexer looking for inputs tries ready sources first. Deliveries, handover, repair, segment counts and checks for empty segments follow their usual order. None can take a report of readiness as confirmation.
- **Fetch prefers peers that aren’t in a data centre.** For each page, the ranking names the peers to try now: those ready for Fetch before those that are not, then those not known to be in a data centre before those that are, and the draw weighted by CPU, memory and connection decides the rest. It names the peers with a no-answer note separately, in the same order. If all have a note, all are to be tried now. If every peer is in a data centre, or none is, the order is the same as without the fact. No other ranking looks at it, and a change to it moves no data.
- **Fetch and Dispatch.** A peer offering too little memory for one page reports that it is not ready for Fetch. A busy fetcher still refuses one address at a time. A missing checkpoint concerns one crawl, so the dispatcher checks the other copies as usual. It makes no report about Dispatch. A peer that cannot render pages stays outside both rankings.
- With one peer on the board, the answer is that peer.
- A peer joining or leaving moves a few positions, not the whole order.

A report says nothing about a particular segment. To find out whether a peer has it and can answer now, ask it.

What a peer does is decided by the algorithm, not by its owner. An owner sets what the peer offers: storage, CPU and memory. The program suggests all three from the computer’s hardware, and most owners never change them. Someone who knows what they want can, for example by offering a big disk and little CPU to help with the archive. Owners do not select jobs. If peers turn out to be overloaded, the ranking is adjusted.

### The plan

**Decided 25 December 2026.** Data goes to the peers that are nearly always on first, and to the others only when it no longer fits there. Every peer works out the same plan from its board, once for each change of the board and not for each segment. The plan names no segment. It gives each peer a **share** for the archive and one for the tables, and the draw for each segment uses those as weights.

```
 one copy  = the lower middle value of the total steps on the board
 archive   = one fifth of it, tables = four fifths
 copies    = 3 at first, or the number of peers if there are fewer

 table speed  = 128 GiB per core for up to 4 cores, 64 GiB per GiB of memory
                or 80% of the storage, whichever is least
 connection   = 20 if direct, 18 if mixed or not known, 16 if relayed
 slow disk    = counts an eighth where marked *

 tables a peer can take  = its part of the step by table speed *,
                           up to 90% of its storage
 room for tables         = 80% of that
 room for the archive    = 80% of its storage, less the room for tables

 for the archive and for the tables
     from step 3 down to step 0
         share what is left in proportion to room x connection *
         * for the tables only
         no peer gets more than one full copy or more than its room

 order   1. peers given a full copy    archive: drawn by storage offered
                                       tables: drawn by table speed x connection *
         2. peers given less           drawn by their share
         3. peers given nothing        drawn by the weights in section 15

 if three copies are not sure enough, share out again for more, as below
```

- **Table speed was measured on 25 December 2026.** Eight cores were no faster than four for one question. Within a step the room for tables is divided by that speed, up to 90% of each disk, and what the fast ones can’t take goes to the others. With nine peers on 4 cores and one on 1 core, all with equal disks, a fast one gets 3.3 times as many tables. With five of each it gets only 1.2 times as many.
- **The connection only shares between equals.** It changes neither the most a peer can get nor the order of the steps. With 1.5 for direct and 1 for relayed, instead of 1.25, tables moved to slow disks that happened to be direct.
- **Among full copies the weights decide only the order.** With three peers or fewer everyone may hold everything, and the first in the order answers. For the tables that order goes by table speed and connection, and a slow disk counts an eighth. For the archive it goes by the storage offered alone. The second copy goes to another fleet than the first, so anything that changes who comes first can change who holds the archive. In a family of three it then answers first for 1 site in 17 instead of 1 in 3. It keeps the same data.
- **A slow disk counts an eighth twice when tables are shared:** when a step divides its room for tables, and when the tables are shared out. Its room goes to the archive instead. With ten equal peers, one of them on a slow disk, that peer holds under 2% of the tables and one of the three archive copies of everything. Reliability still comes first: an always-on computer with a slow disk comes before a laptop with a fast one. Where every peer of a step has a slow disk, nothing changes.
- **Tables and archive share a disk.** Within each step the tables get no more than makes four fifths of that step’s disks, so there is room for the archive too.
- **Table speed divides the tables. It doesn’t limit them.** Decided 26 December 2026. Before that a peer got up to eight times its table speed, and the rest went to the next step. That gave tables to computers that sleep. Beside 40 laptops, an always-on computer with 4,000 GiB and one core kept 43% of the tables when one copy of everything was 2,000 GiB, and a question reached 55% of the data at night. Now it keeps all of them and a question reaches 100%. Networks with several reliable peers get the same plan as before.
- **One computer can end up with more tables than it can read in time.** A question may take 120 seconds. On 4 cores that is enough to read about 250 GB of tables for a question that reads every link. This is extended from a measurement at 71 GB. With fewer cores or a slow disk it is less. Such a question then fails when its time is up. Questions about one site or one address stay fast. Several equally reliable peers share the work, so another always-on computer helps.
- **An equal newcomer takes its fair share,** about 9% when an eleventh joins ten. That spreads the risk and the work of answering.
- **Whole numbers only.** Shares and rooms are rounded down to a byte. An eighth is rounded up, so that a peer never gets nothing by rounding. The sizes of the total steps are rounded up. There is no floating point, so every computer gets the same plan.
- **Small networks need no rule of their own.** With three peers or fewer everyone is a holder. The plan then only decides who comes first.

#### How many copies

**Decided 25 December 2026.** Some networks have nobody who is always on. They keep more copies, so that it is likelier that one of the holders is on. The maintainer’s reason: “There will be networks that simply are unreliable. We want to cater for any kind of network.”

The plan first shares out three copies. From who got them it works out how sure the data is to be reached, once for the archive and once for the tables.

```
 a holder counts  = 0, 0.415, 1.152 or 4.322 for step 0, 1, 2 or 3
 sure             = the sum over the peers of (share / one copy) x what it counts
 room             = the sum over the peers of 65% of the storage, at most one copy each,
                    divided by one copy

 copies           = 3 x 4.322 / sure, never under 3, never over 6 or the room
```

- **The aim is 95% that at least one holder is on.** The numbers are logarithms. A peer at step 1 is on for at least 25% of the time, so 75% of the time it is off. Each number says how often that halves the chance that everyone is off. 4.322 halvings leave 5%. The program counts them in thousandths.
- **This takes peers to be off independently of each other.** Real computers sleep at the same time, so the true chance is lower. Room usually decides before the aim does.
- **One reliable peer with room for everything is enough for three.** It counts 4.322 by itself. A family with one always-on computer, a university, a company and the public network therefore keep exactly the placement they had with three fixed copies.
- **There is one number for the whole network.** A number for each segment was simulated and put the extra copies on the same few peers.
- **The number has parts of a copy, in 256ths.** With 3.5 copies half of the segments have three holders and half have four. A hash of the segment’s key says which. A small change of the number then adds or drops a copy for a few segments and not for all.
- **Extra copies give way first.** There are only as many as fit in 65% of the storage, while the plan fills 80%. As the data grows, the number goes down to three before any third copy lacks room.
- **A network with fewer peers takes what there is.** With five peers there are at most five copies.
- **A new network starts with extra copies.** A newcomer counts as step 1 until it has proved itself, about a week for a peer that is always on. Then the number goes down.
- **The total does not depend on it.** The sketches below count each segment once, so more copies never look like more data.

Simulated with laptops alone, each on for 5 to 11 hours on most days. Full means three copies as a share of all offers. Day is from 8 to 20 h.

| Laptops, data | Copies | Reached by day, three copies and now | At night, three copies and now | First placed, three copies and now |
|---|---:|---:|---:|---:|
| 6, 10% full | 6 | 81% and 92% | 16% and 24% | 90 and 180 GiB |
| 6, 30% full | 4.2 | 81% and 87% | 16% and 20% | 270 and 382 GiB |
| 6, 50% full | 3.1 | 81% and 82% | 16% and 16% | 450 and 464 GiB |
| 6, 80% full | 3 | 81% and 81% | 16% and 16% | 720 and 720 GiB |
| 40, 10% full | 6 | 81% and 92% | 17% and 26% | 786 and 1,572 GiB |
| 40, 30% full | 6 | 81% and 92% | 17% and 26% | 2,358 and 4,716 GiB |
| 40, 50% full | 4 | 81% and 87% | 17% and 21% | 3,930 and 5,292 GiB |
| 40, 80% full | 3 | 81% and 81% | 17% and 17% | 6,288 and 6,288 GiB |

At night one of the six laptops is on for 24% of the time and one of the forty for 44%. No number of copies can reach more than that.

**What a missing or zero value means.** A peer without a step counts as a newcomer. One without a total has no say in the middle value. If nobody has posted a total, there is no plan and the weights in section 15 decide alone. A network with less than 1 MiB is planned as if it had 1 MiB. A leaving peer has no room and no say, but the data it still holds counts.

**How a peer estimates the total.** The count must not depend on who holds what, or it can chase its own tail: data moves, so the count changes, so the plan changes, so data moves again. Each peer therefore reports a **sketch** of the archive segments it holds. For each segment, 256 numbers are drawn from its key and its size, and in each of the 256 places the highest number wins. Merging two sketches keeps the higher number in each place. A segment then counts once, whoever holds it and however many copies there are.

At a renewal, and at a start as described below, the peer merges the sketches on its board with its own present one and reads the size of one copy of the archive from the result. Five times that is one copy of everything, because the archive is one fifth and the tables are built from it. The estimate is within a quarter of the true size at least 19 times in 20. The error stays the same while the data does, so it moves nothing. For one segment a sketch is accurate up to about 512 TiB. Above that it reads too low.

- **A peer remembers what it let go for as long as a report stays up,** three days in this release. A handover and the reports on the board can take days, so nothing may disappear earlier. `held.json` keeps the key, last size and time of every segment it let go, and what it holds now, so that a restart or a crash loses nothing. A segment the peer still holds counts at its present size, or at the last known size while part of it can’t be read. Until the clock is checked nothing is forgotten. Once it is, the peer forgets what is too old and saves that for its next start, without another report.
- **Data that is deleted leaves the total after three days.**
- **A peer never posts without a sketch.** It works one out for the report at each start, before anyone can count without it.
- **The total never exceeds what all the peers on the board offer together.** That is the only limit on a made-up sketch. Peers that lie are not yet a concern.
- **It is worked out at each start and renewal,** and at renewals away from other work. It takes about 11 ms for 5,000 segments.
- **It feeds only the peer’s own estimate, never the plan.** This is the one place with floating point. Two kinds of computer could draw slightly different numbers for the same segment, which changes a vote by a hair and no plan.

The quiet test runs the program’s own functions for the memory, the sketch, the renewal, the vote and the ranking. Each peer has its own board and daily hours, starts or sleeps, copies slowly and can run out of room. After 20 days nothing may move for the next 40.

| Rule | Random networks where data keeps moving | Larger peers on by day only |
|---|---:|---:|
| A sketch of what a peer holds now or held at its last renewal | 0 of 14,000 | 23 of 13,000 |
| A sketch of what it holds now or held in the last three days | 0 of 25,000 | 0 of 13,000 |
| The same, with connections and disk levels that change in the first ten days | 0 of 6,000 | 0 of 6,000 |
| The same, with three to six copies | 0 of 6,000 | 0 of 6,000 |
| The same, without a limit on tables | 0 of 4,000 | 0 of 4,000 |

A further 6,000 networks whose peers are on for only 2 to 9 hours a day, with one hour they share, moved nothing either. 3,269 of them had more than three copies. Where such peers meet only in a chain and never all at once, data kept moving in 44 of 1,500 networks, and in 27 of 1,500 with three fixed copies. Their boards never agree for long. That was so before and is not solved.

In 3 of the 25,000 the named holders alternated for an hour or so each day, although no data moved. Their peers meet only in a chain, so a report can expire before a newer one arrives.

Counts that depend on who holds what were tried before. Stored bytes divided by the copies looped in 6 of 3,000 simpler networks.

The peer moves its total step only when the size is a quarter of a step past the edge between two steps. It posts no total until its board has matched a neighbour’s once, so a newcomer with an empty board doesn’t report an empty network. As soon as it has matched, it renews its report once to post its first total. The offers alone therefore decide for seconds, not for hours. A peer alone posts none and needs none, because it holds everything. A peer that has posted a total before also votes in its report at each start, from its saved board. Otherwise one that is never on at its renewal hour would keep its first total for ever. In 46 of 3,000 random networks that left the total off by more than half.

**What it costs.** With 1,000 peers a plan takes 0.13 ms, or 0.17 ms when it shares out a second time for more copies, and one ranking 0.29 ms, measured on a twelve-core computer. About half of the peers would have to be wrong before the middle value moves the plan.

Section 15 gives the weights for the first and last group.

### Storage offered

Setup saves the agreed storage contribution in `contribution.json` (by default half of the available space on the data filesystem, rounded to whole GiB when at least 1 GiB), and the peer reports and weighs that exact total everywhere. It includes OWC usage already stored and does not fall as the peer fills or as other files use the disk, so filling up lowers no peer’s weight. Systems that place data by weight, such as Ceph and Swift, use a stable storage weight for the same reason. If `contribution.json` omits `disk_bytes`, the peer measures `(available + stored_bytes) / 2` once at startup as a stable in-memory baseline instead of half the filesystem size. Whether a peer has room for a capture is still checked against both the remaining storage contribution and half of the live free space.

In a simulation of 10 peers and 15,000 copies, weighing by the space a peer has left moved 2,423 copies as peers filled. Weighing by capacity moved none. A peer halving its offer moved 717, and a peer joining moved 2,685, which is about its share. The plan divides that capacity between the archive and the tables. Dispatchers and fetchers are weighed by CPU and memory offered, not by disk. Beyond the key and the weight, a second way of ranking is added only when a measurement shows a purpose needs it.

### Still to decide

- What happens to a peer whose disk is later taken by other things. Its offer says it has room that it does not have, so it refuses files and those copies wait.
- How slow relayed peers really are and how many there are. The weights for connections are a first guess.

## 6. A site’s captures are kept together

**Decided 17 December 2026. Revised 26 December 2026.** Captures are kept by site, in segments. A small site is one segment. Each segment has two sets of holders, one for the archive and one for the tables, with three to six peers in each. [The plan](#the-plan) decides [how many](#how-many-copies) and how much each peer gets of both.

**A capture is kept by the archivers of its segment.** In the terms of section 5, that is `choose(ranking(board, segment, archive share, second from another fleet), enough holders)`.

```
 ranking for example.com:   a120   j990   c771   b202   k310 …
                            └───── holders ─────┘
```

- Any peer can work out who holds a capture from its site, the segment signed into it and the board. Nothing depends on who had room on the day the capture arrived.
- A small site stays whole on its holders. A page’s history sits in one place, and one indexer answers a question about the site.
- A peer that joins high in a segment’s ranking becomes a holder and pulls the segment to itself. The peer it displaced can then let go, as section 10 sets out.

All of this happens inside the algorithm. Code outside it only asks who holds an address or a site.

### A big site grows one segment at a time

**Segments never move. Decided 26 December 2026.** When the sealed bytes of a site’s newest segment reach the target, its archivers ask the root archivers to raise the segment count by one. New captures go to the new segment. Earlier segments keep their captures and their holders. Until then a full segment was split and half of its captures moved.

- **The capture says which segment it belongs to.** The dispatcher names the newest segment when it asks for a page, and the fetcher signs that number into the capture. So a capture belongs to one segment for ever, however often it is sent and whoever sends it. The first segment isn’t written down, so a site with one segment needs nothing extra.
- **A dispatcher can be a little behind.** It asks for the count at most every 30 seconds. Captures that still go to the segment before are fine, so a segment can pass the target.
- **A page moved from another network keeps its number.** If two of your computers held the page and both move, they must sign the same capture, or it would count twice. So neither can choose the newest segment for itself. Two sites that were near the target can make a segment twice that size.
- **An archiver confirms a capture only once its segment is counted.** If the count is lower than the capture’s segment, the archiver has it raised first.
- **Whoever keeps a segment has it counted.** An archiver with segment 5 has the count raised to at least 6, however little the segment holds. So the count comes right by itself after two groups meet. An archiver that isn’t a root archiver can raise the count only for a segment it keeps, and for the next one.
- **Any segment can have captures of an address.** A question about one address asks one indexer for each segment of the site, like a question about the whole site. Each sends its newest capture of the address and the asker compares them.

**The site’s root archivers keep the segment count.** They are the holders the ranking names for `example.com` itself. They sign the count and pass it down their chain. **A raised count is used only when two archivers have signed it,** or one if the ranking names only one, so a peer alone also begins new segments. Each archiver saves a count before it signs it or passes it on, so a signature means that the count is saved. A question reads every segment of the highest count it hears of, whether two have signed it or not. New captures need two signatures: if a single signer then didn’t answer, the others would give the old count and an answer could look complete without the newest pages. While only one archiver can sign, new captures go to an earlier segment.

- **The asker takes the highest signed count.** It asks all the root archivers at once. As soon as there is a signed count and at most one archiver hasn’t answered, it stops waiting, because two archivers know every count. If two or more don’t answer, the answer warns that the count is unconfirmed. A peer left out because of a note counts as unanswered.
- **A site with one segment has no signed count.** The asker then waits for every root archiver it was told to try now. If any has nothing yet, or one did not answer and the others know the site as one segment, the asker also checks as many archivers again, further down the ranking. They may have been displaced. When the number of copies falls from six to three, that isn’t far enough down. So the asker also asks every peer that says it still has [segments for others](../glossary.md). In quiet times that is nobody. If one of them doesn’t answer and nobody else has a signed count, the answer says that pages may be missing. If no archiver that answers holds the site and a current root archiver did not answer, the question fails. Section 8 explains when a usable answer may still be incomplete.
- **A displaced root archiver passes the count on** to every current root archiver and keeps it until all confirm. Until its report arrives, usually seconds after the change, a question can miss the newest segments without saying so. A missing count can come from any network member with a valid signature, even after several changes of board. A handover can raise an existing count only if at least one archiver signed both counts.
- **Two groups that grew a site while apart** end up with the higher count when they meet. Segments with the same number are merged like any other copy, so some can be bigger than the target.

**The archive and the tables have the same segments.** We size them for the tables. On 125 saved pages the tables took 4.2 times the space of the archive, or 3.3 times without the largest page. The table of page elements, `dom`, took 88% of the table space. This release uses a target of 256 MiB of sealed archive bytes per segment, about 0.9 to 1.1 GiB of tables.

We considered cutting the archive into fewer segments. With one count, Index 1 can follow Archive 1 for the whole segment, without keeping a second count.

Most sites have one segment. In a simulation of 6,000 sites with a few very large ones, 137 had more.

### What this costs

- A big site needs one number that is not on the board: how many segments it is in.
- Segments move only when the board changes.
- A question about one address in a big site asks one indexer for each segment.
- A peer’s step is its own claim.
- The step shows roughly how much of the time a computer is on. That says something about its owner’s habits.
- A question about everything asks every peer with tables. That is about as many as there are reliable peers until the data no longer fits on them.

### What a site’s holders do

Archivers keep captures, indexers answer questions and the site’s dispatcher runs its crawls. Fetching is shared as section 7 sets out. Holders can be in any country.

Section 12 considers adding indexers for a busy site.

### How crawl status counts captures

**Revised 25 December 2026.** Only the peer that started a crawl lists it. That peer counts the captures the dispatcher reports over the existing stream, including redirects and failed attempts on every site reached. The dispatcher also reports why collection is waiting. It keeps collecting if the reader falls behind or disconnects.

The starting peer saves the counts with the request. After a restart or a lost stream, the next request for status or the list asks the site’s dispatchers in ranking order. An end note settles the count even if takeover from an earlier checkpoint reduced it. Only a dispatcher collecting now can confirm unfinished progress. If none can, the starting peer uses the newest available checkpoint, keeps any later count it saw on the stream and marks both counts **last known**. When checkpoints are equal, a dispatcher collecting or waiting takes precedence over an idle copy. If no dispatcher answers, the starting peer reports **waiting for a dispatcher** and drops the earlier reason. Reading the checkpoint verifies its signature in memory without reserving storage.

The dispatcher reports each capture’s segment with its ID. For each segment the starting peer asks the first indexer in the ranking how many of that segment’s capture IDs are ready to query. If it cannot answer, the peer tries the next. If any segment has no answer, the peer keeps the previous total and marks it **last known**. The indexer reads the capture ID column of the published tables.

Only a request for status or the list starts a check. Concurrent readers share it, and the answer is reused for two seconds. A reader still waiting after half a second sees unconfirmed counts marked **last known** while the check continues. An open Crawls screen, an Agent screen showing the crawl and an Agent waiting to resume ask every few seconds. Once collection has ended and every capture is ready, the saved answer is final.

## 7. Collecting a site

**Decided 17 December 2026. Revised 20 December 2026.** One dispatcher runs the site’s crawls. Many peers can fetch for it. The fetchers send captures directly to archivers (section 15).

```
 (Maya’s peer) ── "collect example.com, up to 10,000 pages" ──▶ Dispatch 1
 Dispatch 1 ── "fetch /terms" ──▶ (b202) ── signed capture ──▶ Archive 1
                                  (b202) ◀── Saved ─────────── Archive 1
 Dispatch 1 ◀── URL, status, links ── (b202)
```

A fetcher learns only the addresses it was given.

- **The request goes to the site’s dispatcher.** It says what to collect and how much. The dispatcher starts on its own saved copy and passes the crawl on in the background, trying lower dispatchers in ranking order until one confirms. The first reply counts the local copy. Until the next available dispatcher saves it, the crawl is not durable yet. The starter gets an updated count when that dispatcher confirms. The peer that asked can stop once another computer has a copy.
- **The starter need not stay connected.** If the dispatcher stops too, the next dispatcher can carry on from the saved crawl and checkpoint. A dispatcher alone can restart from disk.
- **Each peer follows its own board.** A split can leave two dispatchers collecting the same site. Each keeps the pace and counts towards the limit by itself. When the groups meet again, the holders exchange missing files and return to one dispatcher.
- **Repeated work is fine.** Fetching a page twice wastes a little and harms nothing. Each fetch is a real capture with its own capture ID, and no capture is counted twice in an answer.
- **A fetcher keeps nothing.** It signs the capture, sends it straight to the first available archiver in the order to ask and waits for `Saved`. It then returns the address, status, links and confirmed copy count to the dispatcher. One copy is enough to continue collecting. A lost reply need not mean a lost capture.
- **One place sets the pace: the site’s dispatcher.** It lends addresses in fetch ranking order and slows down when the site slows down or refuses. Fetchers are weighed by CPU and memory offered. Being a holder gives no head start. Peers known to be in a data centre come after the others that can fetch, because some sites block data centres. They take a page when the others are full, refuse it or do not answer. The page goes through the peers to try now. If one was full and none took it, the page waits and starts again from a new reading of the board, with nobody left out for failing before. Being full is a reason to wait, not a failure. Only if none was full does the page go on to the peers with a no-answer note. The first versions tried those peers whenever the others were full, and 60 pages with one peer switched off took 10 to 65 seconds instead of one or two. The wait ends after twice the longest time one fetch may take. The crawl then pauses with its progress saved and tries again.
- **Choosing fetchers by IP country is not built.** The proposal would restrict only fetchers, not holders.
- **The crawl is done when its limit is reached or nothing is left.** The dispatcher writes an end note with the time and outcome, never dated before the start. The starting peer shows **finished** or **limit reached** and keeps checking readiness as described in section 6. After a split, only the captures on the surviving list are counted. Others stay in the archive.
- **Overlapping crawls share a queue** for each site (section 16).
- **Asking again is normal and wanted.** Repeated crawls are how a site’s history is built. Each one makes new captures.
- **Dropping repeats is not built.** The plan was to drop an incoming capture when the holder already has one of the same address with the same content from the last 60 minutes. Section 16 leaves freshness for later.

### What this costs

- The dispatcher gets the links after the first archiver saves the capture, not after the next copy.
- If the dispatcher stops before the next dispatcher confirms, the only copy of a crawl may be on the stopped computer.

## 8. Asking a question

**Decided 17 December 2026. Revised 19 December 2026.** A question goes to the peers that keep what it asks about. The asker decides which peer answers for what, and the answer always says how many of those peers answered.

```
 about one site
 (Maya’s peer) ── "what changed on example.com this year?" ──▶ (j990), its first holder
               ◀── the answer, and what it covers ──

 about everything
 (Maya’s peer) ── "how many sites mention arbitration?", and who it is asking ──▶ the peers to try now in the Index ranking
               ◀── each peer answers for the segments that fall to it ──
```

Here a holder means an indexer for SQL and an archiver for an original page. For a named site, each holder tried learns the site’s name. A holder doing the work sees its part of the question.

### Which peers a question should touch

| The question | Peers it should touch |
|---|---|
| Reads no collection data, such as `SHOW TABLES` | Only the peer asked |
| Names one address | One holder of each segment of its site |
| Names one site | One holder of each of its segments. For most sites that is one peer |
| Names several sites | The same, for each site |
| Reads the collection without limiting every input to named sites | The peers the Index ranking names for a question about everything |

An exact address identifies its site. A date, a capture ID, a crawl ID or words in the text do not, so those questions ask about everything. The ranking starts with peers that offer room for tables and applies [section 5](#5-one-ranking). A peer that is off keeps its last report until it expires. If it reported index data, it still counts towards the expected replies. [No-answer notes](#no-answer-notes) decide which to try now.

A segment count or a check that a segment is empty needs an answer even from an archiver that holds no captures. A report cannot confirm either. The ranking keeps those archivers in for both checks.

Asking for one page’s history is expected to be common. On most sites one indexer answers, because the site has one segment. On a big site one indexer for each segment does. Each keeps the rows in order of address and then date, so it finds one page’s history without touching the rest.

### One question, one view

For named sites the asker assigns each segment in turn. A peer checks that its own board names it as an indexer, or that it is a displaced indexer that still has the tables, before it answers.

For a question about everything, the asker sends each peer the same Index weights, the number of copies, who is taking part and who is ready. It includes weights for peers outside the question so the ranking still stops at the same holders. Everyone works out how many holders a segment has from the number they were sent, never from their own board. Each peer uses that view for both word counts and rows. Among the holders taking part, the first ready one answers. If none is ready, the first taking part answers. A lone peer can always answer for its own segments.

If at least one holder takes part, the ranking assigns the segment exactly once, even when boards differ. If an answering peer’s board gives any peer another Index weight, gives another number of copies or names others to take part, a full set of replies still carries a warning until the boards agree. That includes peers outside the question, because their weights decide who the holders are. A difference in readiness alone gives no warning.

If the board names no holder, a collection question fails, whether or not it names sites. The asker never substitutes its own copy. Questions that read no collection data still run locally.

An empty newcomer takes no part while another peer reports tables. Once it has tables it can answer for a segment whose other holders cannot. Even a reply from every peer can miss captures. Reports take time to spread. A returning holder may lack recent captures. The asker has no list of sites to check against.

### While data is moving

**Decided 26 December 2026.** While data is moving, no answer is called complete. OWC still tries to return every row, but does not try to work out which copies are whole.

A peer is moving data when it isn’t ready for Index, or still has segments for others. Both are on the board. A peer that is asked also says so in its reply, and again with its rows, so a change in the middle of a question isn’t missed. A question that is tried again keeps the warning. The answer then carries one warning: **Some computers are still moving data, so some pages may be missing.**

- **A question about everything** warns if any peer asked says so. A peer lists at most 256 KiB of segments for others. The warning covers the rest.
- **A named site** warns only if a holder of its segments is moving data, or a peer says that it still has any segment of that site for others. In a large network something is always moving somewhere, and that shouldn’t put a warning on every answer.
- **A peer that gives no answer says nothing.** For a question about everything the count of replies shows it. For a named site a silent peer that still has the only copy of a page isn’t noticed.

The rows come from wherever the tables are:

```
 (Maya’s peer) ── "what do you still have for others?" ──▶ every peer it asks
               ◀── "tables for example.com" ── (a120), displaced
               ◀── "nothing" ── (j990), now first for example.com, has no tables yet
 (Maya’s peer) ── "a120 reads example.com" ──▶ everyone answering
```

- **The ranking picks who reads each displaced segment** among the peers that listed it. The asker sends everyone the same list, so each segment counts once even when boards differ. If a reader no longer has the tables, the question starts again without it.
- **A displaced indexer stops listing a segment** once every current indexer that can be reached has confirmed it.
- **A list has an upper limit.** What doesn’t fit is left to the usual indexers. The warning is there anyway.

### How it is answered

- **First the asker asks the peers it should touch whether they are there.** The question then goes only to the ones that say yes.
- **The answer says "8 of 10 peers answered".** Ten is the number it should have touched.
- **If a peer stops halfway, the question starts again without it.**
- **For a named site,** the asker tries one holder of each segment at a time, trying ready holders first and peers with a no-answer note last in each group. It tries the next only if the holder is busy, cannot be reached or cannot answer, including when it has none of the segment’s data. The asker reads its own copy only in turn. The answer gives the peer ID for each segment answered and names any missing segments. If none can be read, the question fails.
- **For a question about everything,** one participating indexer counts each segment as above. If it is behind, it counts only what is already in its tables.
- **For both kinds of question,** the answer says how many archived captures the selected tables cover.
- **The asker discards the previous rows on a retry.** For a named site it skips failed holders for this question only. For a question about everything the remaining peers rank again.

Indexers follow the archive as section 15 sets out. An answer covers what the holder’s tables include so far, and says so.

When a search asks a second question to count captures, the answer keeps warnings from either question, including the larger number of captures awaiting indexing. The same captures can occur in both questions. An unconfirmed segment count makes the answer incomplete, even if every indexer answered. JSON calls this warning `unconfirmedSegments` and MCP calls it `unconfirmed_segments`.

**When only an unsigned count of one is available,** the answer warns that pages may be missing if two or more current root archivers did not answer. It also warns if a current root archiver has nothing yet and any displaced archiver the ranking named in its place did not answer, or if a peer that has segments for others did not answer.

One silent current root archiver and one silent displaced archiver can still hide the newest segments if the other current archivers both came back from before the site had more than one. We accept that gap to avoid warning for most sites whenever two computers are off. With more than three root archivers two are off more often, so this warning shows more often in a network of laptops, even when the answer has everything. When the displaced archiver returns it passes on the signed count.

**While a peer is leaving,** a question that reads the collection is incomplete until the peer says it has handed over its last site. This includes named sites, because the asker cannot tell which sites the peer still holds. The leaving peer is outside every ranking and adds nothing to the expected replies. The answer says how many computers are still handing over pages. The desktop marks the answer as partial and leaves a tile empty even if every peer answered. If indexing is also behind, another tile pulses. A removal, an expired report or a new offer of storage also ends the warning.

**When deletion goes ahead**, the peer signs its own removal and sends it to neighbours through the existing fleet updates, even when all the neighbours belong to other fleets. A neighbour that saves the removal closes its connection with the reason `removed peer ID`, drops the report and passes the removal on. The deleting peer gives a neighbour up to two seconds to confirm in this way. For removal over SSH, the leaving peer confirms the marker over the fleet stream before signing, because signing closes the stream. The SSH step immediately following that confirmation locks the peer and checks that both its ID and the ID in the marker match the requested peer before deleting its folder. If a stopped peer cannot start and the person explicitly chooses to discard its pages, the SSH command instead locks the stopped peer, verifies the peer ID and deletes its folder. In that case there is no announcement. If delivery to a neighbour is unknown, including when the fleet stream closed before the announcement, the result warns that the old report can still cause incomplete answers until it expires. Refusing or cancelling the handover sends no removal.

### What a tool does

OWC reads the site restrictions from DataFusion’s plan. It groups the work into one assignment per answering peer. DataFusion Distributed carries the inputs from those peers. DataFusion on the asker finishes any work the holders cannot do, even when that means sending whole columns back.

### What this costs

- Nobody has a list of every site. If all the holders of a site are off, a question about everything cannot know that site is missing. It can only say how many peers answered. Having several holders keeps that rare. When some are off, the answer counts them as missing even if the others hold copies of everything.
- A question about a big site goes to one holder of each segment.
- A question about everything can still reach the whole network if every peer holds tables or nobody has reported any yet. A question that reads no collection data stays local.

### Text search

**Decided 24 December 2026.** Each indexer keeps one text index over the current capture of every page in its segments. It follows the tables and adds no job to the board. The Index ranking decides who holds and answers for a segment, exactly as for SQL.

- **The asker first adds up word counts.** Each indexer counts the pages that have each word. The asker adds these up and sends the totals with the question, so every indexer scores pages in the same way.
- **An indexer that cannot search is passed over,** even if it fails after the words were counted. The next in the Index ranking answers for its segments, and the whole question starts again. If nobody is left, the question fails.
- **An older version never counts as current on a site with several segments.** Decided 26 December 2026. Each indexer knows only the newest capture in its own segments. So the asker takes the best 1,000 matches, looks up the current capture of each page from the same peers and tells every indexer which matches to leave out. If more pages match, the answer still comes, with a warning that some results may show an older version of a page. The same warning comes if the number of captures those peers have changes between the check and the answer. JSON calls this warning `uncheckedVersions` and MCP calls it `unchecked_versions`.
- **Each indexer keeps one version of its text index for the whole answer.** It takes it just before it opens the tables, so the text can be behind the tables but never ahead. The coverage says how far behind.
- **A damaged text index is rebuilt whole** from the saved inputs. Its segments wait until it catches up, and the coverage says so.

### Still to decide

- How asking all peers with tables holds up in a large network.
- Whether the library can carry on past a peer that stops, so the question need not start again.

## 9. Keeping copies the same

**Decided 17 December 2026.** The archivers of a segment keep identical chunks. One archiver writes an open chunk and the others copy it as it grows. Indexers follow the archive to build tables. Dispatchers pass on crawls and checkpoints separately (section 15).

```
 (k310) writes the open chunk for example.com
 (k310) ──▶ (a120) ──▶ (j990)   saved bytes in order
        ◀──        ◀──          confirmations, one step back

 k310 seals: "the chunk ends here, its hash is X"
    the holders seal at the same point and check the hash

 j990 was asleep and missed two sealed chunks
 (j990) ── "which sealed chunks do you have for example.com?" ──▶ (k310)
        ◀── their hashes ──
 (j990) ◀── fetches the two it lacks ── (k310)
```

- **Two holders share one feed for all the segments they share.** Each passes the chunk to the next holder in the ranking. If that fails it tries the next one down. The same feed can carry another site in the opposite direction.
- **The feed stays open between chunks.** The next chunk can arrive without another offer.
- **Confirm one step back.** Each holder appends the bytes in order, checks the hash and replies with the chunk number, end and hash. Its own copy counts as durable when the next holder confirms it.
- **A broken link resumes from the saved end.** The sender checks the prefix before sending the missing bytes. A slow holder can delay the holders below it.
- **Indexers build tables as the archive grows.** During a fast crawl their tables can fall behind, and answers say how far.
- **An open chunk is sealed when it reaches its size or age target, or at midnight UTC.** The writer says where the chunk ends and what its hash is. The holders seal at the same point and check the hash. A sealed chunk never changes.
- **Sealed chunks are the same on every holder, so comparing is comparing hashes.** Two holders agree on a segment when they have the same sealed chunks.
- **A holder that lacks a sealed chunk fetches it** and checks it against its hash. If it cannot continue or shorten the chunk it has, it takes the other one whole and keeps both. Each capture still counts once. If the chunk it has open is in the way, it seals that one first.
- **The first archiver that answers feeds the index.** If the writer has a no-answer note, the next archiver in the ranking passes the open chunk on, without waiting for the next capture.
- **The same content twice is one chunk.** Holders compare sets of hashes, so a file that is there twice changes nothing.
- **An indexer can answer straight after restarting.** It reports how many of the captures it has received are in its tables. Comparing chunks helps it catch up, not decide whether to answer.
- **A returning peer can answer before it has caught up.** An indexer that knows it could not get a chunk is different: it isn’t ready for Index until it has it. Until it has fetched what it missed, an answer can leave recent captures out and still be called complete. With three peers and a few captures to fetch, this lasted up to 20 seconds. Decided 25 December 2026: this gap stays. No peer knows the moment it has everything, because the pass at start-up mostly offers what a peer has and cannot name a site that is new to it. A notice for a fixed time after each start was turned down, because in a large network it would be on many of the answers to questions about everything.
- **A confirmation says whether the peer keeps the file.** An indexer deletes its input once the tables are built, but still knows its hash. Boards can differ for a moment, so one peer can be an archiver on the sender’s board and only an indexer on its own. Decided 26 December 2026: the peer that has the file says whether it keeps it as an archiver, and nobody works that out from their own board. Only then does it count as a copy for letting go or towards the confirmed copies. “I have used this file” counts only for passing input on to the next indexer.
- **A displaced indexer compares chunks too.** It asks each current indexer which of its chunks, by hash, are in finished tables.
- **A displaced archiver seals its open chunk** and offers the segment to the current archivers the ranking says to try now. A displaced follower seals its copy without claiming takeover. The peer lets go only when all current archivers have confirmed every sealed chunk by hash. It offers to different holders alongside each other. As soon as a holder accepts an offer, the next offer to it can start while the first segment transfers. A busy holder can delay its own offers only. Every ten seconds it queues failed offers for each holder whose queue has drained, so a slow holder gets a turn for every site. When the holders change, each must confirm again, even if an earlier offer is still finishing. The archiver finds the sites again on restart.

### When a file is damaged

**Decided 25 December 2026.** Damage to one site’s files leaves the peer and other sites running. The ranking stays the same.

| What happens | What the peer cannot read or check |
| --- | --- |
| The peer cannot start | Its keys or network membership, a shared folder, a record needed to finish an interrupted change, or an open WARC whose writer cannot be tied to a site. Keep the folder as it is and check the backup. |
| Writes pause for one site here | Its saved open WARC, writer record, site folder or checkpoint. Other sites can keep collecting. |
| The peer reports the problem and carries on | A sealed WARC, its location or offsets, a site’s tables, a signed segment count, a crawl checkpoint or a saved list. The affected work uses what can still be read or asks the next holder. |

A temporary read error fails that attempt. It does not mark the file as damaged. Disk accounting names unreadable site folders and counts the files it can read. An incomplete scan cannot remove a site from search.

- **Restart from the checkpoint.** The peer opens the index at its saved length without reading sealed WARCs. The checkpoint holds both the state needed to continue hashing capture IDs and the hash at the saved end. The peer checks that the two agree. If that state is absent or incompatible, the next append closes the old index chunk at its saved end and starts another. To recognise a repeated capture, the peer uses the IDs in published tables and reads the remaining entries from the index and their originals.
- **Check the open WARC up to its saved end before discarding an unconfirmed tail.** If the saved part is damaged, keep the entire file and pause writes for that site on this peer. The next archiver in the ranking can take new captures. A damaged peer key or network file still prevents a start.
- **Keep a damaged file untouched until a good copy can take its place.** A peer that finds damage during its monthly check or when building tables, reading an original, checking a copy before sending it or running `owc doctor` remembers the file and its stamp in memory. It leaves that copy out of lists, offers and confirmations. A displaced archiver keeps the site even if every other file is confirmed. A replacement is checked afresh. If an offset points to unreadable data in a sealed WARC, the peer checks the WARC against its hash outside the store lock. A matching hash puts the fault in the offsets. The result holds until the file’s stamp changes.
- **Use the readable tables.** For a named site the asker tries the next indexer in order, then the first one that can still read part of the site if none can answer in full. A question about everything reports damage and incomplete coverage. If reading originals reveals damage, the asker can retry the question once for all the affected originals. Each published document keeps its row with `NULL` for text that cannot be read. New captures in a healthy chunk of the same site can still appear in tables and search even if an earlier chunk could never be indexed.
- **Keep a damaged crawl checkpoint until a good copy arrives.** The peer can start without that checkpoint and names it in `owc status` and `owc doctor`. When a dispatcher supplies a valid copy or writes a new checkpoint, the peer gives the damaged file a second name with a hard link, then renames the replacement over the original name. A crash leaves a checkpoint under the original name at every step.
- **Set a damaged list aside.** The peer names it in the log, `owc status` and `owc doctor`, and starts with an empty list. Dispatchers continue from their own checkpoints. Saved views can return from the fleet because only an explicit deletion removes a view on another computer.

**Checking and repairing sealed chunks.** Decided 26 December 2026.

- **Each peer re-reads its own sealed chunks about once a month,** one at a time and at no more than a tenth of the disk’s speed. The time to the next chunk depends on its size and on how much of the last 30 days the peer was on. A full read decides: a file that can’t be opened or has another hash is damaged, and one with the right hash isn’t any more. The peer saves its position, the damaged chunks it knows and the two totals it reports in `chunks.json`, so a restart carries on. It keeps no list of the chunks it has read.
- **A damaged chunk is repaired at once.** The peer first looks for a second copy of the file in its own folder. Then it asks the other archivers for that one hash, in the order of the ranking. The damaged file stays until the checked replacement is on disk, and the good file then takes its name. If nobody can supply it, the peer keeps the file, reports it and asks again after ten minutes, or sooner if the archivers change. A good copy that anyone brings through an ordinary comparison takes the damaged file’s place in the same way.
- **Nothing is saved that might already be there.** A peer recognises a repeated capture by its published tables. If a chunk was damaged before its tables were built, the peer can’t know what it held. It then refuses new captures and chunks for that segment, with the reason “damaged file”, and the sender tries the next archiver. The peer catches up after the repair. When the ranking names no other archiver, the segment counts as full and the site’s next segment begins. No capture can be counted twice after a repair, and no segment is rebuilt.
- **A copy counts for letting go only if its bytes were read within the last day.** This holds when a displaced archiver lets go, an indexer drops an input, a peer leaves or is deleted, or data moves away. The peer asks right before it deletes and then checks that the ranking and its own files are still the same. What it heard earlier only tells it when to try. A displaced archiver needs every current archiver. An indexer needs two, or the only one the ranking names. An archiver that hasn’t read the chunk lately reads it then. A long read is confirmed at a later try. The peer remembers what it read only in memory.
- **The sketch doesn’t change.** It says how much data there is, not how many good copies, so damage moves nothing.

Damage to an open WARC that nobody reads before sealing can go unnoticed until a later read.

If the offsets are damaged at the same time as a crash, recovery may be unable to distinguish a damaged entry from an unconfirmed tail. When damage pauses a site at start-up, restart the peer after restoring the file. A wrong offset into an open WARC pauses that site until a restart. A location file with a wrong but well-formed hash keeps the site marked as damaged until a restart.

### When the writer stops

If the writer stops, the next available archiver takes over. A change of archiver need not change the site’s dispatcher.

- **Seal the copy on the holder taking over.** Suppose A wrote nine captures, B confirmed eight and C saved six. If A stops, B seals at eight, sends C the two missing captures and the seal, and carries on in another chunk. The ninth page may be fetched again.
- **When A returns, it takes B’s seal.** A puts its unconfirmed ninth capture in a sealed chunk of its own, shortens the original to eight and passes the new chunk on. Any other holder that saved more than B does the same.
- **A holder keeps one open chunk per segment.** If a different chunk is needed first, the writer can seal early.
- **The sealed chunks in a segment’s archive have no fixed order.** They can come from different writers over time.
- **Each peer numbers captures for itself.** A holder keeps the writer’s bytes exactly as they are and gives each capture its own local number, so chunks from different writers never clash. The number shows in no answer.
- **A capture that ends up in two sealed chunks is counted once,** by its capture ID.

### When holders compare

Two things trigger a comparison straight away:

- The peer itself wakes up.
- A fellow holder comes back, or a new one appears. They compare the segments they share.

Otherwise a peer goes round its segments one at a time, with a pause between each. That gives a steady trickle, never a burst, however much the peer holds.

An archiver, and an indexer too, compares with every archiver that has no no-answer note. An indexer first tries the indexers before it, which spares the archivers. If no archiver answers, it tries the other indexers. Decided 26 December 2026: before that a holder stopped at the first reply, and a chunk only another archiver had could be missing for a long time.

**An indexer gives the archivers an input none of them has.** Until one of them takes it, the indexer says it isn’t ready, so answers warn that data is still moving. They keep it as one more chunk. This happens when a writer goes off before another archiver has all of its chunk. If the chunk is still open, the archivers say in the comparison that they don’t have it, and the indexer seals its copy first. An archiver that takes a chunk from a peer that isn’t an archiver compares with the other archivers straight away, so it doesn’t wait for the round. A holder joining between two others catches up from both sides before taking new bytes. Two holders first compare one hash of their list of sealed chunks for the segment. Only if it differs do they send the lists.

The more segments a peer holds, the longer a round takes. With ten seconds between checks, 1,000 segments take about three hours and 10,000 about a day. That is acceptable, because the round only has to catch what the two triggers miss. Ten seconds is a starting figure.

The round is not optional. Without it, a holder that missed the writer’s last offer stayed without the chunk for good on a quiet network. Measured, the round costs a peer about 0.65 MB an hour at rest, however many sites it holds. That is roughly 470 MB a month.

### What a tool does

iroh-blobs fetches a sealed chunk by its hash and checks it on arrival.

Iroh carries the feed on one stream in both directions. OWC takes turns between segments and keeps track of how far each holder has confirmed. iroh-blobs needs a fixed hash, so it cannot follow an open chunk.

### What this costs

- One feed per pair, with a position per active segment. Up to eight segments at a time take turns sending at most 256 KiB each. A slow peer can hold up several sites. Longer writes wait in temporary files until the holder can check and save them.
- A crawl, capture or end note that reached only one holder is not durable. It is lost if that holder’s disk is. A takeover never discards it, so a page fetched again in the meantime is kept twice, as two captures.
- Frequent changes of archiver can mean more, smaller sealed chunks and sending the same bytes again.
- Only indexers parse captures. Each builds all the tables for its segments.
- During a fast crawl, questions cover only captures already indexed. At full speed, indexers had tables for 77 of 4,000 captures when the archive finished, and needed two and a half minutes more. The maintainer accepted this. If it comes to matter, the parser can be made faster, or a big site can have smaller segments so more indexers parse in parallel, as sections 6 and 15 set out.
- A takeover can leave copies of the same capture in different chunks. Comparing them costs space and time.

### Still to decide

- Whether to adjust the [size and age targets](../running-a-peer.md#how-holders-keep-a-site) for sealing chunks.
- Whether the pause should shrink with the storage a peer offers.

## 10. Computers coming and going

**Decided 17 December 2026.** If a peer disappears, its captures are copied elsewhere in time. A broken feed can move the work before the ranking changes.

```
 holders of example.com:   (a120)   (j990)   (c771)         next in its ranking: (b202)

 j990 goes quiet            a120 sends to c771. The ranking stays the same
                            while j990’s report is still up.

 its report goes off        (a120) ── "you hold example.com now" ──▶ (b202)
 the board                  (b202) ◀── pulls the captures ── (a120) (c771)

 j990 comes back            (j990) compares with the others and fetches what it missed
                            (b202) checks the holders have everything it has, then lets go
```

- **A peer is here while its report is up.** That is the only clock. There is no separate wait before giving up on a peer.
- **A failed delivery goes to the next holder.** There is no separate list of temporary holders.
- **When a holder’s report goes off the board, the ranking names another peer in its place.** The remaining holders tell it, and it pulls the segment from them.
- **A peer is reached by its ID.** Where iroh’s own lookup cannot find a peer, a peer asks its neighbours for the address. No address is put into a peer report.
- **A change of the plan moves data the same way.** The plan changes when a report arrives or expires, when a peer’s offer or reliability step changes and when the middle total moves by a step. Any of these can also change the number of copies. Three days off do not lower a step. A peer whose report expires still leaves the plan until it is back.
- **A peer that comes back rejoins in ranking order.** It catches up before taking new bytes. A returning first holder takes the work back as in section 9.
- **When the ranking changes, a peer lets go of a segment only when two things are true.** It is no longer one of the segment’s holders, and every current holder has confirmed that it holds everything the peer holds.
- **An extra copy goes the same way.** When the number of copies goes down, the holders that are no longer named are displaced like any others: they keep the segment until every remaining holder has confirmed it, and their tables answer until then. Tested with real peers: six computers at step 1 held six copies, two at step 3 joined, and the number went down to three without a moment with fewer than three.
- **A displaced indexer keeps its tables until every current indexer can answer.** Decided 25 December 2026. Every thirty seconds it asks those the ranking names for a handover. It lets go once all of them have every chunk it has in finished tables. While it has an open chunk of the segment it waits until that is sealed. Meanwhile it goes on building tables from the inputs it has.
- **A full peer lets displaced tables go early.** When it refuses data for lack of space, or stores more than it offers, it drops one displaced segment at a time and measures again. Those that others have confirmed go first. It first saves that it dropped the segment, with the hashes of its chunks. If that fails, it drops nothing. A segment with an open chunk stays until that is sealed. It never deletes archive chunks for this. It goes on saying that it has segments for others until every current indexer has finished tables for those chunks.
- **Tables on a peer that offers no storage are not kept,** because no question reaches it.
- **A segment is let go of as a whole,** never one chunk at a time. A peer that is still writing a segment keeps it until it stops.
- **A peer leaving on purpose says so first.** It offers no storage while the command holds the local control connection or the fleet stream open. Every ranking leaves it out. It seals its open chunks and offers its sites like any other displaced holder. It keeps the originals until deletion. Closing the connection or restarting before the peer commits to deletion restores its offer. The owner’s limits stay on disk unchanged.
- **Deleting a peer needs one confirmed copy elsewhere.** Decided 25 December 2026. For each sealed chunk, at least one current archiver on another computer must confirm its hash. Different archivers can confirm different chunks of the same segment. This includes the hashes of damaged chunks that the leaving peer can no longer send. A holder cannot confirm a chunk it knows is damaged, either for deletion or to let an indexer discard its input. The ranking names the archivers to ask, including those in other fleets. A holder with a no-answer note cannot count. A change of holders invalidates the confirmations. The count for a site is the lowest count among all the chunks of its segments. The remaining holders make any missing copies through ordinary repair.
- **The peer holding the files decides when deletion is safe.** The command asks it to delete on the same connection that started the handover. It asks current archivers again, without using earlier confirmations. A leaving peer refuses to confirm a copy even before its new offer reaches the board. After checking the last segment, the peer asks each archiver it relied on whether it is staying and which of those chunks it still holds in good order. The questions go out together, one per archiver unless the list exceeds the message limit. A refusal or lost reply restarts the check once. If the second check also fails, the peer keeps its files. A holder can still leave in the short time between its last reply and the marker. The peer checks the replies against the current holders and its current files under the store lock, then checks the command connection again under the same locks after syncing the temporary file and just before renaming it to `deleting`.
- **Moving to another network runs the same check.** Decided 26 December 2026. A fleet takes the pages it fetched along. For every other page the old network needs one confirmed copy elsewhere first, or the person’s choice to discard it. A file with pages from several fleets counts as one that stays. The peer reads which fleet fetched each capture, stops accepting pages, checks, then stops. It writes no `deleting` marker and signs no removal, because its folder is still needed for the move. If the check fails, the peer stays in the old network with all its files.
- **An interrupted deletion needs a fresh decision.** The leaving peer writes its ID to `deleting` before signing its removal and stopping. Starting a marked peer stops with instructions and leaves its files in place. A snapshot restored in place can have the same identity as the original folder. Only the person knows whether to keep it. To finish, `owc peer delete` locks the stopped peer, reads its ID and the marker, shows what the folder holds and asks once. The desktop app asks the same question. A review alone changes nothing. When replacing a peer, the marker goes with the old folder in the exchange.
- **The command reports two counts.** It stops if any site has no confirmed copy elsewhere and no progress has been made for a minute. It can finish with sites down to one copy and says how many. It names up to twenty sites in each group when asking for a decision or giving the result. If the peer has no neighbour, it says that it could not reach another computer in the network. Only an explicit choice to discard the pages bypasses the check. The board still says the peer is handing over pages until every current holder has confirmed, as in section 8.

### How long a report stays up

This release keeps a report on the board for three days, long enough for a weekend away. A peer renews its report every six hours. After a longer absence, the peer that steps in needs a copy of the captures. Coming back moves almost nothing if the returning peer kept its disk.

The slow clock applies only while several holders remain.

### Still to decide

- How long a peer waits after confirmation before letting go, so that a holder flickering on and off causes no copying back and forth.

## 11. Joining

**Decided 17 December 2026.** A person installs OWC, accepts or changes what it offers, and the peer starts helping by itself.

```
 (k310, new) ── opens its invitation: which network, and up to four contacts ──▶ (a120)
             ◀── the whole board ──
 (k310) ── posts its report: 200 GiB offered, FI, CPU and memory offered ──▶ the board

 now everyone sees k310
 (j990) ── "fetch /pricing for me" ──▶ (k310)                               fetching from day one
 (a120) ── "you rank high for example.com, here it is" ──▶ (k310)           filling up, gently
```

- **The person creating a network chooses its name once.** In the app and at an interactive prompt, OWC suggests a name from the local account and shows it for editing before creation. Unattended creation without a name leaves the network unnamed.
- **An invitation tells a peer which network to join and whom to contact.** People who receive it see the network’s name if it has one.
- **It names the inviter and up to three contacts from [the ranking](#contacts).** It gives addresses for the inviter only, and just the peer IDs of the others, because it can be published. A new peer looks up their addresses when it joins. Only the inviter signs, so the others can be off when it is made.
- **A new peer starts from all its contacts at once and saves them.** While it has no neighbour it tries all of them about once a minute, says that none has answered and connects by itself when one returns.
- **A newer invitation to the same network adds its contacts.** The peer keeps its ID, fleet, pages and saved views. It saves up to 16 contacts, as many as four invitations can name, so that the list and the tries stay bounded. The oldest go first.
- **A peer checks the list when it reads an invitation.** It refuses one with more than three ranked contacts, a peer named twice or an address besides the inviter’s.
- **The owner chooses what to offer: storage, CPU and memory.** The program suggests all three from the computer’s hardware. An owner who knows what they want can change them. A contribution that cannot be read, or that has any of storage, CPU or memory set to 0, is an error: the peer refuses to start and says what is wrong. The same error stops a running peer. If the computer cannot measure a positive share of each resource, the peer refuses to start.
- **CPU and memory limit how many tables a peer gets.** [The plan](#the-plan) sets the limit, and section 15 gives the weights. The tables took 4.2 times the space of the archive on 125 saved pages (section 6), about four parts to one.
- **Joining is the consent.** A peer that joins fetches, keeps captures, builds tables and answers as the algorithm decides. There is no switch for any of these. The program says so before a person joins, and someone who does not want that does not join.
- **The peer posts its report on startup.** Each peer includes the newcomer in its rankings when the report reaches its board. Matching a neighbour’s board does not prove that everyone agrees.
- **It fetches from day one.** Fetching needs no history, so a newcomer is useful straight away.
- **A newcomer starts level with a laptop.** It has reliability step 1. It becomes a holder straight away if the peers above it are used up, and otherwise once it has proved itself. A displaced holder waits for confirmation before letting go (section 10).
- **There is no trial period.** A computer that is always on earns step 3, and with it a full share, in about a week.
- **One peer is a whole network.** Creating a network is being its first peer. The second peer to join pulls a copy of everything.

### What a tool does

A newcomer compares with its first neighbours straight away and fetches what it lacks. It then knows its board has matched a neighbour’s, as section 2 sets out.

### What this costs

- Copying data to a newcomer costs the existing holders upload even if it leaves the next day.

### Still to decide

- How gently a newcomer is filled.

## 12. A site becoming popular

**Proposed 17 December 2026. Still open.** When many people ask about one site, more indexers could answer for it. Nothing here adds archive copies. The difficulty is that the board does not say which site is busy.

```
 many peers ask about example.com
 (askers) ── questions ──▶ (a120) (j990) (c771)          all three keep answering "busy"

 its indexers raise copies wanted from 3 to 4
 the index ranking now names four holders:     a120   j990   c771   b202
 (b202) follows the archive and builds the tables

 the next asker tries a120, then j990 if a120 cannot answer, and so on
```

- **The first defence is already there.** When a holder is busy, the asker tries the next holder in the ranking.
- **A holder counts, for each site, how often it has to say "busy".** The board cannot do this. It shows how busy a peer is, not which site is the cause.
- **When a site has been too busy for long enough, its holders raise its copies wanted.** The proposal is for the root archivers to keep that number beside the segment count.
- **The holders are then that many peers from the ranking,** by the same rule as always. Askers find the extra holders the way they find any holder, and a restart forgets nothing.
- **When the site has been quiet for long enough, its holders lower the number.** The peer that is no longer a holder lets go as section 10 sets out.
- **The number of copies wanted needs a limit.** None is set.
- **It is built once a measurement shows that the holders a segment already has are not enough,** not before.

This does not help a short burst. Copying a site takes longer than ten busy minutes, so during a burst askers are told "busy, try again shortly". Each extra holder costs one more copy of the tables and the work of fetching and parsing the archive.

### Proposed values

These are starting figures for a future release.

| Measure | Proposed value |
|---|---|
| A site is too busy when its holders turn away more than this share of askers | 10% |
| Holders are added after a site has been too busy for | 1 hour |
| Holders added at a time | 1 |
| An extra holder lets go after the site has been quiet for | 3 days |

The share of askers turned away measures demand for one site. How hard the computer is working covers all its sites together.

### Still to decide

- How a site’s holders agree on copies wanted, given that it can go down as well as up.

## 13. Values set by each release

**Decided 25 December 2026.** Every peer on the same release uses the same values. A change reaches each computer when it upgrades. During an upgrade, two versions can briefly disagree, including about when a report leaves the board.

| What the release sets | Value |
|---|---|
| Most requests to one site per second from each dispatcher | 100 |
| How long a peer report stays on the board | 3 days |
| Maximum age of an open archive chunk or table stream | 15 minutes |
| Target sealed archive bytes per segment | 256 MiB |

The segment count only goes up. A new target applies to the newest segment of each site. Earlier segments stay as they are.

Peers keep the admission key used by networks created with the defaults in 0.1.29. Old invitations with those defaults still work. A network created with other values uses the release values after upgrade. Until all its peers upgrade, the old and new groups have different admission keys.

## 14. Upgrading

**Decided 17 December 2026. Revised the same day.** An owner starts an [upgrade](../running-a-peer.md) on one computer. When it posts its new version on the board, other peers in the same fleet can follow. Peers in other fleets and removed peers cannot trigger an upgrade. A peer works only with peers on its own version and treats the rest as asleep.

```
 version 13 comes out. Every peer is on 12.

 (a120) upgrades and restarts              it works only with peers on 13.
                                           j990 and c771 look asleep to it: still holders, asked nothing.

 (j990) (c771) upgrade a few hours later   all three are on 13 and work together again.
                                           Nothing was copied in between.

 (f400) never upgrades                     to the others it is a peer that went quiet.
                                           After the stay-up time they take over its sites.
```

- **Headless peers follow automatically.** They stagger their restarts. A desktop app downloads the update and waits for its owner to choose **Restart to update**. Setting `OWC_NO_UPDATE_CHECK=1` turns off automatic checks and upgrades.
- **A peer works only with peers on its own version.** Same version means same behaviour, so nothing has to be translated between versions.
- **A peer on another version is treated as asleep.** It still counts as a holder, so nothing is copied because of it. It does not fetch, keep or answer, and the next in line takes its place for each delivery and each question, as the second [principle](../principles.md) says.
- **A version difference alone moves no captures.** A peer report stays up for three days, and a release reaches every peer in hours.
- **A release that changes a ranking can move captures.** The old holders keep them until the new ones confirm.
- **A peer that never upgrades is treated like any peer that went quiet.** After the stay-up time, section 10 applies and others take over its sites. When it does upgrade, it catches up without losing its disk.
- **While a release spreads, a question may reach fewer peers.** It says so, as section 8 sets out.

### What a tool does

OWC downloads the release from GitHub Releases over HTTPS, checks the archive against `SHA256SUMS.txt` and checks the new program’s version. It installs the browser before replacing the running version.

### What this costs

- Whoever signs releases can change what every peer does.
- For a few hours the network is in two halves that do not work together.
- If the parser changed, every indexer rebuilds its tables after it upgrades. It reads the signed inputs it kept, so nothing is fetched again.

### Still to decide

- From which moment the stay-up time runs for a peer on an older version. It keeps posting its report, so the report’s own date does not say. One candidate is the release date carried inside the newer version, which is the same on every upgraded peer.
- Who holds the key that signs releases.

## 15. Separate rankings

**Decided 19 and 20 December 2026. Built for 0.1.12 (unreleased).** Contact was added on 26 December 2026 and is [set out below](#contacts). The other four rankings use storage, CPU and memory offered on the board. Since 25 December 2026 Archive and Index follow [the plan](#the-plan), and Dispatch counts reliability step 3 twice. Fetch ignores reliability. In all four a direct [connection](#the-steady-connection) weighs 20, a mixed or unknown one 18 and a relayed one 16. Each job has its own key prefix. Archive and Index use the segment key. Dispatch uses the site. Fetch uses the address. Contact uses the invitation. [How the offers are weighed](../running-a-peer.md#read-the-board).

| Job | Weighed by | Keeps |
|---|---|---|
| Fetch / Fetcher | CPU and memory offered, among complete peers. Peers known to be in a data centre come after the others that can fetch | Nothing |
| Dispatch / Dispatcher | CPU and memory offered, twice that at reliability step 3, among complete peers | Crawls, checkpoints and end notes |
| Archive / Archiver | Its share in the plan. Among peers with a full copy: storage offered. Among peers with none: storage left after counting tables, at least one for a positive offer | Captures in chunks |
| Index / Indexer | Its share in the plan. Among peers with a full copy, or with none: its table speed, which is 128 GiB per core for up to 4 cores, 64 GiB per GiB of memory or four fifths of the storage offered, whichever is least. Among full copies a slow disk counts an eighth | All tables, including `dom` |
| Contact | Its reliability step. Among peers on the same step all weigh the same | Nothing |

```
 Fetchers ── captures ─────────────▶ Archive 1 ──▶ Archive 2 ──▶ Archive 3
                                        │
                                        ▼
                                     Index 1 ────▶ Index 2 ────▶ Index 3

 Fetchers ── (URL, status, links) ──▶ Dispatch 1 ─▶ Dispatch 2 ─▶ Dispatch 3
    ▲                                    │
    └── addresses ───────────────────────┘
```

When a clock jump locks a dispatcher, the next dispatcher in the ranking resumes from the last saved checkpoint. If there is none, the crawl pauses until a dispatcher is available. The clock check changes neither Archive nor Index, so the peer keeps its captures and answers questions from others.

Nobody is given a job by its owner. A computer with a huge disk and a small CPU gets a large share of the archive. A fast laptop with little disk can dispatch and fetch without storing an archive. Building tables also needs disk. A big server ranks high for all four. An owner who offers a big disk and little CPU gets an archive machine the same way, on any computer.

### Why

Measured on 17 December 2026, on one twelve-core computer:

- One writer doing everything kept about 50 captures a second across 10 sites. The aim is 1,000.
- Archiving alone ran at about 11,500 captures a second on one core, once it did not wait for the disk. That was with a 2 KB test page.
- Parsing alone ran at about 60 pages a second on one core, on saved pages with a median of 32 KB and a few very large ones.

The last two used pages of different sizes, so they do not give an exact ratio. They do show that parsing costs many times more CPU than archiving. A computer with a huge disk and a small CPU can keep far more than it can parse, and the one place every capture passes through should do only cheap work.

### What a first try showed

The archive side of the split was then tried as a throwaway: a coordinator that only checks and passes captures on, and three archivers that confirm to disk in groups. No tables were built.

- With the 2 KB test page, all three holders kept about 5,300 captures a second. At 1,000 a second, a capture counted as kept within 58 ms.
- With the saved pages, they kept 530 to 720 a second on long runs. Those pages average 316 KB because of a few very large ones, so that is 167 to 228 MB of HTML a second. All three holders shared one busy disk.
- Confirming in groups took 35 lines. A holder made 170 to 650 confirmations for every 1,000 captures, against 4,000 in the earlier build.

The maintainer accepted this as meeting the aim for the direction. The real build is checked at 1,000 ordinary pages a second, kept by all the archivers.

The first real build of following was then checked that way: a writer and three holders as separate peers, with pages of 57 KB on average. All three holders kept 1,586 and 1,605 captures a second on a quiet machine, and 965 and 822 when the disk was busier. The maintainer accepted that as passing.

### The dispatcher

- **The first available dispatcher in the order to ask coordinates the crawl.** A dispatcher that starts or resumes because an earlier one has a note asks that dispatcher once whether it is available, alongside the crawl. If it answers that it can lead, the work goes back to it. A running dispatcher ignores a note about itself. The dispatcher sets the pace, lends addresses and takes back only `(URL, status, links)`. The captures never pass through it. It slows the crawl when the archive cannot keep up.
- **Each dispatcher needs a little disk.** Dispatch 1 saves crawls, crawl checkpoints and end notes locally and passes them to Dispatch 2, which passes them to Dispatch 3. At each step a copy is durable when the next dispatcher has saved it, as the third [principle](../principles.md) says. When the board changes or a dispatcher becomes reachable again, dispatchers pass on missing copies of the saved crawl, latest checkpoint and any end note, even after collection has ended. If an unfinished crawl cannot be passed on, the dispatcher tries again after 3 seconds, then waits twice as long each time, up to 30 seconds.
- **A displaced dispatcher passes on what it has saved.** It tries the current dispatchers the ranking says to try now. It keeps its copy until every current dispatcher confirms the same or a later checkpoint. If the author of an unfinished checkpoint says it is still collecting, the other displaced dispatchers leave it to hand back the live frontier. If it cannot answer, they pass on their saved copies.
- **A dispatcher repairing a checkpoint** checks later holders and earlier holders separately, in the order to ask within each group. Only a later holder can confirm a downstream copy.
- **A handover can fill a missing crawl or bring its checkpoint up to date.** A current dispatcher missing the crawl can take a copy from any network member after checking the author’s signature. It need not know who held the crawl on an earlier board. If it already has the crawl, it confirms an identical copy with `Saved` without writing it again. It accepts a change only for a newer revision of the same crawl signed by the same author. On refusal the sender tries the next rank. After takeover the current dispatchers pass on the new dispatcher’s checkpoints as usual.
- **The board decides how long the starter waits.** After handover the former dispatcher stops following the crawl. After a handover or a lost stream for a saved crawl, a command still waiting for the final report says **waiting for a dispatcher**. The starter checks every two seconds and passes on any waiting reason. It keeps trying during a shortage of memory or while a dispatcher has yet to answer and the others have no copy. A displaced dispatcher may still be handing the crawl over. The command and crawl status report that no computer has the crawl any more only when all dispatchers in the same non-empty ranking have confirmed they have no copy in checks spanning at least a minute. A missing reply starts the minute again. If the ranking is empty, the dispatcher keeps the saved frontier and the starter reports that the crawl is paused. Collection resumes when a dispatcher returns.
- **The queue is temporary.** After a restart the dispatcher can pick up from its checkpoint. If it cannot answer, the next dispatcher takes over. A dispatcher that sees only itself on the board gives the board one connection deadline to change before resuming another dispatcher’s checkpoint. This does not delay new crawls or a lone dispatcher’s own restart. `owc crawl status` can still find the crawl and its end note without looking in the archive.

We considered `iroh-docs` for checkpoints. We would have to share namespace secrets and run a gossip swarm for each site. The signed entry and its contents travel separately, as we saw in section 2. There is no `Saved` to say the next dispatcher has the checkpoint itself.

### Archivers and indexers

- **Archive chunks contain captures alone.** The fetcher sends its capture straight to the segment’s archivers, one at a time in the order to ask, until one saves it.
- **The first copy is saved, not durable yet.** Archive 1 replies `Saved` with the confirmed copy count as soon as it has written the capture. In the background it passes the capture to Archive 2, then tries Archive 3 if Archive 2 fails, and so on. Archive 1 counts its copy as durable once the next available archiver has saved it. Archive 2 applies the same rule to its own copy. A board change or a returning holder starts repair of open and sealed chunks, even after collection ends.
- **Index 1 follows Archive 1 for the same segment.** If Archive 1 fails, Index 1 tries the next archiver. Index 1 passes the open chunk to Index 2, Index 2 to Index 3 and so on. Each builds all the tables, including `dom`, and answers SQL. A holder in both rankings keeps the archive.
- **An indexer checks before dropping its input.** After publication and any required downstream confirmation, it asks the current archivers which of its sealed chunks they have read within the last day. It groups hashes by segment and splits long requests to fit the message limit. It drops an input that two of them confirm, or the only one the ranking names. Different archivers can confirm different chunks. It keeps every other input and tries again every ten seconds, also when its disk is full. It then takes nothing new, like any full peer. An absent chunk could still be on its way. This does not delay publication. The indexer retains signed inputs, compressed document text and chunk hashes.
- **A displaced indexer seals any remaining input.** If any chunks remain, they become an ordinary displaced archive, offered to the current archivers as in section 9. If only tables remain, it lets them go once every current indexer can answer, as in section 10.
- **Archive and Index have three to six holders, Dispatch up to three.** A lone peer confirms locally. The number of archivers and indexers comes from [the plan](#how-many-copies). Every root archiver signs the segment count, so a signed count carries up to six signatures.
- **An indexer that was away** knows which chunks it has parsed by their hashes. For sealed chunks it missed, the ranking names earlier indexers starting with the nearest, then archivers in rank order. It names each source once. Ready sources come first, with no-answer notes last in each group. If all the tables of a segment are lost, questions about it wait for them to be rebuilt. The archive still holds the captures.

### A second copy in another fleet

**Decided 24 December 2026.** Peers in one fleet tend to stop together. After first place in the Archive and Dispatch rankings, the best-ranked peer from another fleet moves up to second. The others keep their order.

- With one fleet on the board, the order does not change.
- A peer with no weight for the job is not moved up. A peer that the plan gives nothing can be. If all the reliable peers are in one fleet, the second archive copy goes to a less reliable computer.
- Index does not follow the rule, because its tables can be rebuilt from the archive. Fetchers keep nothing.

Simulated with 5,000 sites and three archivers each:

| Network | Every copy in one fleet, before and after | Copies that move | Most loaded archiver, against its share of storage |
|---|---:|---:|---:|
| One fleet of 3 | 100% and 100% | 0% | 1.0 times |
| A fleet of 3 and 2 other peers, all equal | 9.9% and 0% | 3.3% | 1.1 times |
| A fleet of 3 with 1,000 GiB each and a laptop with 100 GiB | 94.9% and 0% | 31.6% | 10.3 times |
| The same fleet and 2 such laptops | 90.7% and 0% | 30.2% | 5.4 times |

A small peer in the only other fleet fills early. It never keeps more than it offers, and it protects as much as it has room for. Putting all three copies in different fleets was simulated too. It asked about twice as much of each laptop in the last network.

### Contacts

**Decided 25 and 26 December 2026.** An invitation names peers a new peer can contact. The inviter is always one of them. The Contact ranking picks up to three more, so that joining works while the inviter is off.

- **The highest [reliability step](#the-reliability-step) comes first.** Peers on the same step are ordered by the draw alone. Offers and connections don’t count, because being a contact takes hardly any work.
- **The key is a random number for each invitation.** Different invitations then name different reliable peers, and joins are spread out.
- **The second contact comes from another fleet when there is one,** even if it is less reliable.
- **The inviter is not ranked.** It is left out before the ranking gives second place to another fleet.
- **A leaving peer is never a contact,** because it offers no storage. Neither is a removed peer, because its report is off the board.
- **A no-answer note doesn’t count.** An invitation is used later, and the reliability step already says who is likely to be on then.
- **Not ready doesn’t count.** It is about data a peer still has to copy for a job, and a contact needs none.

`make simulate` shows the share of invitations with at least one ranked contact on while the inviter is off. Each laptop is on for 5 to 11 hours on most days, mainly in the daytime. In the first four days everyone is on step 1, so the ranking can’t tell an always-on peer from a laptop.

| Always on, in one fleet | Laptops | First 4 days | After that |
|---:|---:|---:|---:|
| 1 | 10 | 54.1% | 100% |
| 3 | 10 | 75.3% | 100% |
| 3 | 30 | 51.5% | 100% |

### Checking the result

The starting peer shows how many captures the crawl collected and how many are ready to query (section 6). SQL tries indexers, not archive-only peers. Its coverage describes the inputs the answering holders have seen. `owc doctor` checks local files and SQL inputs, so an archive-only peer need not have any tables and an index-only peer need not have permanent archive chunks.

### What this costs

- A capture travels down two chains. The dispatcher no longer has to receive it and send it on.
- Dispatchers write and copy a small record of the crawl.
- While tables move, both the old and the new indexers store them. With six peers and all three indexers replaced at once, the tables took twice their usual space for about half a minute.
- Every indexer needs room for all the tables. Rebuilding them costs another read of the archive and another parse.

### Still to decide

- Where to compress each capture so that it is compressed only once. In the first try every holder compressed every capture itself.
- What a holder does after it stops in the middle of a group.

## 16. The frontier

**Decided 17 December 2026.** The frontier is the set of addresses still to fetch. Each site has one temporary queue shared by its crawls.

```
 (Maya’s peer) ── "I want example.com/*, up to 10,000 pages" ──▶ (k310) dispatcher of example.com

 (k310) keeps example.com’s part of the frontier
    │  hands out addresses at the site’s pace ──▶ fetchers ──▶ example.com
    │  takes back the address, status and links once the archive has saved the capture
    │  finds a link to other.org/page
    └── "other.org/page, for Maya’s crawl" ──▶ (m220) dispatcher of other.org
```

A fetcher learns only the addresses it was given. A dispatcher sees the crawls for its site.

- **The frontier covers the whole network and is kept site by site.** One dispatcher at a time runs each site’s queue. Any peer can work out who that is from the ranking.
- **Any complete peer can register a crawl** with the starting site’s dispatcher. It gives a name, starting address, pattern, limit and start time.
- **A link to another site is handed to that site’s dispatcher.** So a crawl can follow links across sites, and no peer fetches a site that is not its own to pace.
- **The queue is working memory only.** It holds addresses still to fetch and those out on loan. When a crawl is done, its entries go. The dispatchers keep the named crawls, checkpoints and end notes as section 15 sets out.
- **One place sets a site’s pace.** Every fetch of a site goes through its dispatcher, and a fetcher takes addresses for a site only from the peer its own board names as the dispatcher. The limit covers the whole network while there is one dispatcher for the site.
- **Choosing depth and freshness is not built.** A future crawl could skip a fetch if a recent enough capture already exists.
- **A capture does not belong to a crawl.** It says that this address was fetched on this date. The dispatcher records the capture IDs for each crawl in its checkpoint. The desktop activity chart matches the pattern and time on the starting site.

### How the queue works

Settled on 17 December 2026 from a study of how established crawlers split and pace a frontier (Mercator, UbiCrawler, BUbiNG, Heritrix, StormCrawler and the URL Frontier work).

- **The first available dispatcher in the site’s ranking lends addresses.** Fetchers send captures to archivers, not back to the dispatcher.
- **Sealing a chunk does not end a crawl.** On restart or takeover, the dispatcher resumes unfinished crawls from saved frontier checkpoints without reading captures. A sudden stop can mean fetching pages again.
- **Overlapping crawls share a temporary SQLite queue.** An address needed by two crawls can be fetched once.
- **Only a matching address costs a place in the crawl.** The dispatcher arranges a fetch of a starting page outside the pattern for its links without keeping it. If the start is flagged and the pattern has a wildcard, the dispatcher also tries the starting host’s front page once, before following links. The same rule applies there. Both requests take their turn at the site’s pace. A link handed to another dispatcher is not a new start.
- **The dispatcher dates its captures.** A loan carries the time at lending. The fetcher adds the time on its steady clock from receipt until the response. The dispatcher measures the interval from lending to receipt of the reply on its own steady clock. A date before lending or later than the lending date plus that interval is a lost loan. A dispatcher fetching for itself uses its own clock.
- **Only a complete peer dates work.** A locked peer cannot date a crawl start, loan, capture, checkpoint or end note. The web’s time is never used for these. After a small backward correction the dispatcher reuses the [site clock](../glossary.md) until the computer’s clock catches up. It ignores any date more than five minutes ahead, whether in memory, in the crawl start or in a saved checkpoint. It still restores the remaining waits from the checkpoint. An end note still cannot predate the start of its crawl. As on `main`, a new crawl after a restart does not know the site’s newest date, so after a small backward correction its first capture can predate the last one by up to five minutes.
- **A fetcher borrows one address at a time.** Once an archiver confirms the capture, the fetcher returns the URL, status and links. If the stream fails or the deadline passes, the dispatcher tries the next ranked fetcher at a free place. A lost confirmation can mean fetching the page twice. The deadline allows 10 seconds for lookup and 30 for the response.
- **Each dispatcher limits how many requests a site gets in any one second.** This release allows 100. The limit is counted at the site and not at the dispatcher, because requests travel for different lengths of time and can bunch up on arrival. So a site has that many places. A request takes one when its address is lent, and gives it back a second after its answer has come back. Starts are spread evenly as well. A slow site or a `Retry-After` can delay new starts. See [pacing and exceptions](../running-a-peer.md#share-a-crawl).
- **A link to another site is handed over with one credit from the crawl’s budget, and goes one step.** Budget is taken off before it is handed over, so it is never spent twice.
- **A dispatcher need not wait for earlier loans to expire.** Earlier loans can still reach the site. After a split, status counts each capture ID once and reports how far the total exceeds the limit.
- **A peer has at most four connection attempts outstanding, and at most one to any one peer.** The rest wait in turn, and waiting does not use up a deadline. Without this, asking for 1,000 sites at once swamped the asking peer’s own connections. A crawl that cannot be registered is reported when that happens.

Left for later: freshness, a pace for each host inside a site and robots rules. OWC does not read `robots.txt`. Use test sites only.

### What running the pace showed

One site of 1,000 pages and ten peers, in the test world. Five rounds each, medians, measured by an evaluator that built none of it.

| | Earlier build | Pace of 10 | Pace of 100 |
|---|---:|---:|---:|
| Seconds from the first request until every page is on three peers | 108 | 102 | 12 |
| The same, counted from a fresh start | 108 | 216 | 126 |
| MB sent by all peers | 2,186 | 77 | 67 |
| Most requests the site got in any one second | 10 | 10 | 91 |

- **No second went over the pace** in any round.
- **The first request took about 114 seconds after a fresh start in these rounds.** The dispatcher then waited two minutes from startup, part of which passed before the crawl arrived. We removed that wait on 19 December 2026.
- **At a pace of 100, tables trail the copies.** The slowest holder had about 420 captures still to index when the last copy landed, and caught up in about 8 seconds.
- **With 1,000 small sites, every round kept all 1,000 captures.** The earlier build kept a median of 615 and completed no round.
- **With 50 peers and 200 pages, all eight rounds that started completed.** The earlier build completed none and left pages unvisited. The machine was heavily loaded in these rounds, so the rates are less sure than on the big site.

### What the wait did

On 18 and 19 December 2026 we compared the two-minute wait (plus one second when the dispatcher changed) with no wait. Ten peers, one site of 1,000 pages, 100 requests a second. Three rounds of each case with each rule, no trials replaced.

| | With the wait | Without the wait |
|---|---:|---:|
| Fresh start: seconds from a crawl to the first request, median | 118.4 | 0.04 |
| Network cut with two dispatchers: most requests in any one second | 180 | 91 |
| Same cut: seconds above 100 requests a second, median | 4.5 | 0 |
| Same cut: seconds above 100 requests a second, worst | 6.8 | 0 |

Both dispatchers waited the same two minutes and then fetched together. Without the wait, the two bursts happened to fall about 109 seconds apart. That does not show the pace holds when both dispatchers fetch at once. In every cut, with or without the wait, the site served every page twice.

### What this replaces

- One crawl per site at a time. A site has one queue that serves many crawls.
- The question of whether a crawl’s name carries its site.
- The peer that was asked doing the collecting itself.

### What this costs

- **A limit across sites is approximate.** Each site’s part is given a share of a crawl’s budget.
- **Dispatchers of popular sites get the most work.**
- **Following links more than one step into other sites could queue a lot of addresses.** That is not built.
- **Once a crawl is done, nothing says who asked for a fetch.**
- **A site can see duplicate requests and more than its set pace.** Each dispatcher keeps the pace by itself. The site can get the full pace once for each group of peers that names its own dispatcher, for as long as the groups stay apart. There is no fixed bound on the total. Even after a change, requests the previous dispatcher lent out can still arrive.

### Still to decide

- Whether robots rules are read, and with which library.
- How a crawl’s budget is shared between sites.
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

- **An owner sets what the peer offers and which sites it contributes to.** The algorithm decides what the peer does for those sites: fetching, dispatching, keeping and answering. Owners still do not select jobs.
- **The site is the only unit.** A peer contributes to one site or to many. There is no named group of sites above a site. One can be added if it is ever needed.
- **A site has one set of contributors,** however each of them came to it. Its holders, its dispatcher and its fetchers are named by the ranking from among them.
- **A peer is in one network.** Nothing here crosses networks.
- **A new contributor is useful at once.** It fetches straight away and counts as a holder later, as section 11 sets out.
- **A peer can ask about the sites it contributes to and about its own fleet’s crawls.** A question that names no site covers those, not everything the network holds.
- **Anyone in the network can see which sites exist,** and for each how much has been collected and how many peers contribute to it.
- **A crawl started by hand stays on the fleet that started it.**
- **A site with few contributors is less safe.** With fewer contributors than the fewest holders, the ranking takes the contributors there are, as section 6 does for a small network. That is accepted.
- **A public network is an ordinary network whose invitation has been published.** It needs no code of its own.

### Why

- **It gives a reason to contribute.** A peer gets a site’s data by helping to carry it.
- **A question that names no site reaches fewer peers.** It goes to the holders of the sites the asker contributes to, where section 8 asks the Index ranking for the whole network.

### What this changes elsewhere

- **"What we hold to".** An owner also picks sites, where today an owner sets only what the peer offers. The third [principle](../principles.md), on when data is durable, is then only as strong as a site’s contributors: a site that one fleet contributes to can be lost with that fleet.
- **Sections 5 and 6.** The ranking for a site runs over its contributors, not over every peer on the board.
- **Section 8.** A question that names no site goes to the holders of the sites the asker contributes to and to its own fleet.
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
- Who may register a crawl for a site, how a crawl started by hand is kept inside one fleet, and how it fits beside section 18.

## 18. How often a page is fetched

**Agreed as the direction on 19 December 2026. Not built.** A network collects the sites its peers contribute to without being asked. The proposed page freshness target says how old the newest capture of an address may get before the network fetches it again.

```
 small site, 100 pages   ▮ all fetched ........ 7 days ........ ▮ all fetched ........
 wikipedia.org           ▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮▮  always on its oldest page
```

The second line is a site with more pages than its pace can fetch in seven days.

- **An address is due again when the newest capture in which the site answered is as old as the page freshness target.** An answer is the page itself, a redirect or "not found". The network’s own collecting does not fetch the address again before then.
- **The target applies to every address the network has captured or found a link to,** whether or not it is a page in the glossary’s sense.
- **The dispatcher fetches what is due, oldest first, at the site’s pace.** There are no runs, so nothing has to finish and nothing waits in between.
- **It is a target and not a promise.** How fresh a site really is depends on how many pages it has and on its pace.
- **The proposed target is seven days for every site.** A target for each site would need someone to decide it for each site.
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
- **Section 16.** The frontier holds what is due for the sites a network collects, not only the addresses of unfinished crawls. How a crawl, and the freshness it may ask for, fits beside the target is not decided.

### What this costs

- Every visit adds a capture, so a site’s history grows even when its pages do not change.
- A site with more pages than its pace can fetch within the target is never as fresh as the target says.
- A broken link that stays on a site is tried every time the target comes round.

### Still to decide

- How soon an address is tried again after an attempt that got no answer.
- How a page that has not changed is kept, so that the same bytes are not stored again.
- What stops a site that never ends, such as a calendar, from crowding out its older pages.
- Whether the target later varies by page: sooner for a page that changed last time, later for one that did not.
