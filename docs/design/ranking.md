# Ranking and algorithms rework

**Draft, started 17 December 2026.** This describes proposed behaviour. Nothing here is built. For how OWC works today, see [Running a peer](../running-a-peer.md). Words are used as in the [glossary](../glossary.md).

The aim is for every peer to compute the same ranking from the same board. A peer then knows which peers should fetch, keep or answer something without asking around, and without a record of who was chosen.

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

**Decided 17 December 2026: each network keeps its board in one shared [iroh-docs](https://github.com/n0-computer/iroh-docs) document.** A peer posts its peer report by writing its own entry. iroh-docs spreads the entry, stores it and works out what another peer is missing.

### When a peer writes

- At startup.
- When a fact in its peer report changes.
- On a slow repeat, as proof that it is still there. Without the repeat nobody can tell an unchanged peer from a silent one.

Figures that drift, such as bytes stored, are refreshed only at the repeat.

A peer report stays up for a set time after it was posted. After that it is off the board, unless the peer has renewed it. How long it stays up is a network setting, as section 10 sets out. The repeat comes four times within that time, and at least every six hours.

A short timer is ruled out. The facts every peer must agree on move slowly, and at 250 bytes a peer report a ten-minute repeat alone would cost each peer about 10 GB a month in a network of 10,000.

### How a peer report reaches everyone

```
 a fact changes, or every 6 hours
 (a120) ── writes its entry in the shared document ──▶ gossip ──▶ (j990) (c771) …
                                                       each stores it on disk

 (k310) wakes up or joins
 (k310) ◀─ "my fingerprint for entries A–M is X" ─▶ (j990)    same: skip that half
        ◀─ "and for N–Z it is Y" ─────────────────▶           differs: split it and compare again
        ◀── only the entries that differ ──
```

Everyone learns a120’s facts. j990 learns which entries k310 lacked, and nothing else about it.

- **Live.** A write travels over the document’s gossip topic to the peers that are running.
- **Catching up.** A peer that was away compares fingerprints of ranges of entries with a neighbour. They split the ranges that differ and compare again, until only the differing entries are left to send. This is [range-based set reconciliation](https://arxiv.org/abs/2212.13567).
- **Kept.** Each peer stores the document on disk, so a restart does not forget the board.

### What iroh-docs does

| Job | How |
|---|---|
| Finding what differs | Range-based set reconciliation between two peers |
| Telling OWC about changes | An event for each entry received, naming the peer that sent it, and one when a sync finishes |
| Spreading a new entry | iroh-gossip |
| Keeping entries across restarts | One database file |
| Proving who wrote an entry | Each entry is signed with its author’s key |
| Refusing dates from the future | Entries dated more than ten minutes ahead are rejected |

### What OWC still does

- **Takes old reports off the board.** Nothing in the document expires by itself. OWC leaves out a peer report that has been up longer than the set time. The timestamp is signed, so every peer makes the same cut.
- **Accepts one entry per known peer.** A document has one write key, which every member must hold. OWC therefore takes only the entry whose author is a known peer without a removal.
- **Defines what a peer report contains.** Section 3 sets out version 1.

### What this replaces on `main`

- The contribution report and its exchange: a pull from one neighbour every five minutes that lists peer IDs and times, holds at most 1,024 reports, keeps them in memory for six hours and loses them on restart. The peer report takes its place.
- Probably the 180-second contributions sent to direct neighbours, which `main` uses to choose peers today. That is settled with the rankings, not here.

### Alternatives set aside

| Alternative | Why not |
|---|---|
| [iroh-smol-kv](https://github.com/n0-computer/iroh-smol-kv) 0.5.0 | Simpler. It expires silent entries and lets only a key’s holder write under it. But it re-sends everything it holds instead of finding differences, and keeps nothing on disk. As far as we read, nothing in it rejects a date from the future. |
| [iroh-willow](https://github.com/n0-computer/iroh-willow) | Would let each peer write only its own entries. The [published crate](https://crates.io/crates/iroh-willow) is an empty placeholder. |
| Extending the contribution report exchange on `main` | Would need storage on disk, broadcast to the whole network and reconciliation written by us. |

### Read, not yet run

The choice rests on reading the documentation of iroh-docs 0.101.0 (released 15 June 2026), iroh-smol-kv 0.5.0 (19 November 2026) and [iroh-gossip](https://docs.rs/iroh-gossip/0.103.0/iroh_gossip/) 0.103.0. Nothing has been run. A five-peer experiment should confirm:

- How many bytes a catch-up takes with 1,000 entries when none, one or ten differ.
- That a peer report’s content follows its entry by itself. An entry holds only a hash, a size and a timestamp; the content is a separate blob.
- That a peer can use its own key as the author key, so that author and peer ID are the same.
- What one peer report costs in bytes with both signatures.

### Versions

iroh-docs 0.101.0 needs iroh-gossip 0.101 and iroh-blobs 0.103. `main` uses 0.103.0 and 0.105.0. One side has to move. The choice was made on what the technology does, not on which versions line up today.

## 3. Peer report, version 1

**Decided 17 December 2026.** This is a first guess. It will change as we learn more.

The peer ID and the time of posting come with the iroh-docs entry, so they are not fields of the report.

| Field | What it is | Why it is included |
|---|---|---|
| Storage offered | The most storage the peer will use for OWC in this network. Its owner sets it | It is the one dial an owner turns. The compute a peer needs for keeping captures, building tables and answering follows from this figure |
| Bytes stored | How much OWC has stored on the peer | With storage offered, it shows how full a peer is and whether files are spread fairly |
| Fleet ID | The peer’s fleet | Peers in one fleet tend to fail together |
| IP country | As in the glossary | Where a fetch comes from, and where copies sit |
| Software version | The one version of the program | It tells others how this peer behaves. See section 4 |
| When it is usually running | For each hour of the week, in UTC, the share of that hour the peer was running, with the number of weeks measured | How much a peer can be counted on, and at which hours. Holders are chosen so that their hours cover each other. A short history marks a newcomer |
| CPU busy over the last 24 hours | The share of its CPU that OWC used | Whether a peer is carrying more than it comfortably can |
| Work done in the last 24 hours | Captures fetched and queries answered | Whether work is spread evenly |
| Download and upload speed | Measured from real transfers | What a peer can fetch and hand over. Fetchers are chosen by this, not by storage |
| CPU and memory | What OWC may use on the peer | How much a peer can fetch at once. Rendering pages in a browser needs both |

Everything else in section 1 waits until we have a reason to add it.

### Still to decide

- How much compute a peer must have for the storage it offers.
- How CPU busy is measured, and against what.

## 4. One version

**Decided 17 December 2026.** There is one version for the whole program, and the peer report carries it. Any change to something peers must agree on raises it: the report, a ranking, the parser or anything else.

- Same version means same behaviour.
- A newer peer knows what older versions did. An older peer knows only that a higher version is newer than itself.
- The network runs as the highest version that more than two thirds of the board are at or above.
- A peer below that version does nothing new and tells its owner to upgrade. Section 14 sets out what it may still do.

An older peer cannot tell a harmless release from a breaking one, so it treats every newer version as breaking. That is deliberate. It keeps versioning to one number, and it encourages people to upgrade.

An older peer must still be able to read a newer report. So the report only gains fields, and readers skip the ones they don’t know.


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

What a peer does is decided by the algorithm, not by its owner. An owner sets the storage offered and nothing else. There are no limits or switches for fetching, building tables or answering. If peers turn out to be overloaded, the ranking is adjusted.

Holders are weighed by storage offered. A peer that offers twice the storage has twice the compute for keeping captures, building tables and answering. Fetchers are weighed by what they can fetch, which has little to do with disk. Beyond the key and the weight, a second way of ranking is added only when a measurement shows a purpose needs it.

### Still to decide

- How coarsely the ranking reads storage offered, so that small changes don’t move captures.

## 6. A site’s captures are kept together when they fit

**Decided 17 December 2026.** Captures are kept by site. The peers that keep a site’s captures are its holders.

**A capture is kept by the first peers in its site’s ranking that have room for it, as many as it takes to be sure enough of reaching one.** In the terms of section 5, that is `choose(ranking(board, site, storage offered), enough holders, has room)`.

```
 ranking for example.com:   a120   j990   c771   b202   k310 …

 at first            kept by             a120 · j990 · c771
 j990 fills up       new captures go to  a120 · c771 · b202      j990 keeps what it has
 a120 fills up       new captures go to  c771 · b202 · k310
```

The example uses three holders. How many there really are is set out below.

- A small site stays whole on its first holders. A page’s history then sits in one place, and a question about the site goes to a few peers.
- A peer that offers a lot of storage holds a large site whole, simply because it never fills.
- On smaller peers the same site spreads down the ranking, one peer at a time, as each fills.
- A new peer with room, high in a site’s ranking, pulls that site to itself. Peers further down can then let go of it.

Keeping a site together is a preference, not a requirement. No peer is made to hold a huge site’s whole history, and there is no fixed size at which a site is "too large". Nobody needs to know how big a site is. Room comes from the peer report: storage offered and bytes stored.

The board can show room on a peer that has just filled, because bytes stored is refreshed only at the slow repeat. That does no harm. The peer says it is full when asked, and the sender moves to the next peer. The board saves pointless asks. The peer’s own reply is the truth.

All of this happens inside the algorithm. Code outside it only asks who holds an address or a site.

### How many holders

The network sets how sure it wants to be of reaching a capture, not how many copies to keep. The target is the share of the week during which at least one holder is expected to be running. The default is 99%. The number of holders follows from who they are.

Each peer report says when the peer is usually running, for each hour of the week. Walking the ranking, the algorithm takes peers whose hours add to the hours already covered, until the target is met.

```
 a weekday, in UTC        0        6        12        18       24
 a120  office, Helsinki            ██████████
 j990  office, Helsinki            ██████████
 c771  office, Seattle                          ██████████
 b202  office, Tokyo      ████████                          ██
```

Three holders that each run eight hours on weekdays cover 24% of the week if they keep the same hours, and 71% if their hours follow each other. The same storage reaches three times as far. Here the algorithm takes a120, passes over j990, and takes c771 and b202.

- A peer is passed over if it adds almost nothing to the hours already covered.
- The walk stops when the target is met, or when no peer would add anything. A network of office computers is not asked for more and more holders that all sleep at night.
- There are at least two holders whenever there are two peers. Covering the hours is about reaching a capture now. Two holders also protect against losing a disk for good.
- A peer in a fleet already chosen does not count again. Peers of one owner tend to stop together.
- With fewer peers than the target needs, the algorithm takes what there is. One peer on the board means one holder.

A fixed number of holders would be wrong both ways. Two peers that are always on already reach 99%. Three office computers with the same hours reach 24%.

### What this costs

- We learn that a site is too big for a small peer when that peer fills, not before.
- "Who holds this capture?" has no exact answer from the board alone. It depends on who had room when the capture arrived. The answer is near the top of the ranking, and a peer finds it by asking down the list.
- A large site spreads by when its captures arrived, not by address. A page’s later versions can land on a different peer from its earlier ones.
- The number of holders for a capture can change as peers’ usual hours drift. The algorithm reads the hours coarsely, adds a holder readily and drops one slowly.
- A peer’s usual hours are its own claim, and a newcomer has none yet.
- The board shows when each computer is usually on. That says something about its owner’s habits.

### What a site’s holders do

They keep its captures, build its tables, answer questions about it and run its crawls. Fetching is shared with other peers, as section 7 sets out. Holders can be in any country.

A site that is too busy for its holders needs more holders for the same captures. Fullness does not cover that. The holders notice it and ask for more.

### A crawl is just a query

Every capture says which crawl it belongs to, so "what did this crawl collect" is a question over captures. There is no separate record of a crawl to keep, copy or look up. Most crawls target one site anyway.

### Still to decide

- How coarsely a peer’s usual hours are read, and how slowly a holder is dropped.
- How far down the ranking the algorithm looks for a peer with the right hours.

## 7. Collecting a site

**Decided 17 December 2026.** Fetching is separate from keeping. A site’s holders run its crawls, and many more peers can fetch for them.

```
 (Maya’s peer) ── "collect example.com, up to 10,000 pages" ──▶ holders: (a120) (j990) (c771)

 a120 has the turn. It hands out addresses and takes back captures:

 (a120) ── "fetch /terms" ──▶ (j990)   a holder
        ── "fetch /about" ──▶ (c771)   a holder
        ── "fetch /blog"  ──▶ (b202)   next in the site’s fetch ranking, a laptop that happens to be on
        ── "fetch /docs"  ──▶ (k310)   next again
        ◀── signed captures ──

 (a120) ── the new captures ──▶ (j990) (c771)      b202 and k310 keep nothing
```

A fetcher learns only the addresses it was given.

- **The request goes to the site’s holders and stays with the site.** The peer that asked can stop straight away.
- **One holder runs the crawl at a time.** It hands out addresses and takes back captures. If it stops, another holder carries on.
- **The holder running a crawl says so about once a minute** to the site’s other holders. After five minutes of silence the next holder in the site’s ranking takes over, and the one after it at ten minutes, so two never jump in together. Five minutes is a starting figure.
- **Silence means no word from the holder, not no new captures.** A site can ask a crawl to slow down, and the crawl then goes quiet for a good reason.
- **A holder that comes back stands down** if it finds another holder running the crawl.
- **What to fetch next is worked out from the captures.** It is the links found so far that match the request and have not been fetched. There is no list to hand over.
- **A fetcher keeps nothing.** It gets an address, fetches it, signs the capture and hands it back. If it vanishes, the address is given out again. Fetching needs almost no memory of the past, so a peer that is rarely on, or whose disk is full, can still be a good fetcher.
- **A crawl is as fast as the number of peers fetching for it, up to what the site can take.** The holder running the crawl adds fetchers while the site keeps answering as quickly as before, and pulls back when the site slows down or refuses.
- **The site’s holders are asked to fetch first,** because their captures need no extra step. Then come other peers, in the order of the site’s fetch ranking.
- **Fetchers are weighed by what they can fetch:** bandwidth, CPU and memory, not storage offered. Rendering pages in a browser is coming, and it needs CPU and memory.
- **A crawl can ask for fetchers in one IP country.** That restricts only the fetchers. Holders can be in any country.
- **The crawl is done when its limit is reached or nothing is left.** Progress is a count of captures.
- **One crawl per site at a time.** Before asking, a peer checks with the site’s holders that no crawl of that site is running. If one is, it gets that crawl’s details and starts nothing.
- **Asking again is normal and wanted.** Repeated crawls are how a site’s history is built. Each one makes new captures.
- **The holder running a crawl drops repeats.** It drops an incoming capture if it already holds one of the same address with the same content from the last 60 minutes. Sixty minutes is a starting figure.

### What this costs

- A capture travels one extra step, from the fetcher to a holder, unless the fetcher is a holder.
- The crawl pauses for about five minutes when the holder running it stops, until another holder takes over.

### Still to decide

- How a peer’s bandwidth, CPU and memory become one weight.

## 8. Asking a question

**Decided 17 December 2026.** A question goes to the peers that keep what it asks about. The answer always says how many of those peers answered.

```
 about one site
 (Maya’s peer) ── "what changed on example.com this year?" ──▶ (j990), one of its holders
               ◀── the answer, and what it covers ──

 about everything
 (Maya’s peer) ── "how many sites mention arbitration?" ──▶ every peer on the board
               ◀── each peer answers for the sites it counts ──
```

A holder learns what was asked. Nobody else does, unless the question goes to everyone.

### Which peers a question should touch

| The question | Peers it should touch |
|---|---|
| Names one site | One holder of that site |
| Names several sites | One holder of each |
| Names no site | Every peer on the board |

Part of an address names its site. A crawl does too, if the crawl’s name carries its site. A date, a capture ID or words in the text do not, so those questions go to everyone.

Asking for one page’s history is expected to be common, so an address narrows a question twice. It names the site, which picks the peers. It also goes along with the first "are you there?", so that only peers holding something for that address get the question. A holder keeps a site’s captures in order of address and then date, so it reads one page’s history without touching the rest.

A site that has spread over several peers is in pieces. The algorithm cannot say exactly which peers hold a piece, but it names every peer that could, straight from the board: everyone from the top of the site’s ranking down to its last current holder.

```
 ranking for example.com:   a120 (full)   j990 (full)   c771   b202   k310   f400 …
                            └──────── could hold a piece ────────┘
                                             └ holders now, they have room ┘
```

The asker asks them all at once. A peer that holds nothing of the site says so straight away.

### How it is answered

- **First the asker asks the peers it should touch whether they are there,** and whether they hold anything for what the question names. The question then goes only to the ones that say yes.
- **The answer says "8 of 10 peers answered".** Ten is the number it should have touched.
- **If a peer stops halfway, the question starts again without it.**
- **For one site, one holder answers.** The asker picks the least busy from the replies. There is no second holder to check against.
- **The holder says what its answer covers:** whether its tables include everything it holds, and when it last agreed with the site’s other holders. A holder that has just woken up says it cannot tell yet, and the asker picks another.
- **For everything, each site is counted by the first of its holders that is answering.** No page is counted twice.

An answer is as fresh as the holders’ last agreement, a few minutes at most.

### What a tool does

DataFusion gives the question’s conditions, so the site it names can be read from the plan. DataFusion Distributed takes the list of peers, runs one task on each and reports how each task ended. This was read in its documentation and in the code on `main`, not run.

### What this costs

- Nobody has a list of every site. If all the holders of a site are off, a question about everything cannot know that site is missing. It can only say how many peers answered. The 99% target keeps that rare.
- A spread site costs a few empty replies.
- A question that names no site asks every peer.

### Later

Text search is for later. However it is done, it needs its own index. Where that index lives is not decided.

### Still to decide

- How the pieces of a spread site are each counted once.
- How asking every peer holds up in a large network.
- Whether a crawl’s name carries its site.
- Whether the library can carry on past a peer that stops, so the question need not start again.

## 9. Keeping copies the same

**Decided 17 December 2026.** A site’s holders that have room hold the same captures. They notice gaps by themselves and fill them.

```
 holders of example.com:   (a120)   (j990)   (c771)

 a new capture arrives     (a120) ── passes it on at once ──▶ (j990) (c771)

 j990 was asleep and missed some
 (j990) ── "my fingerprint for example.com is X" ──▶ (a120)
        ◀── "mine is Y, and here is a sketch of what differs" ──
        ── "send me these three captures" ──▶
        ◀── three signed captures ──
```

j990 learns which captures it lacked. a120 learns that j990 was behind.

- **Holders compare with one capture fingerprint per site.** If the fingerprints match, they are done. That is the usual case.
- **If they differ, a difference sketch finds exactly which captures differ.** Nobody sends a list of everything it holds.
- **Whoever lacks a capture asks for it,** and checks its signature and content when it arrives.
- **Until a holder agrees with the others, it answers questions with "cannot tell",** as section 8 sets out.
- **A full holder keeps what it has and takes nothing new.**

### When holders compare

Three things trigger a comparison straight away:

- A new capture arrives. It is passed on at once.
- The peer itself wakes up. It compares before it answers questions.
- A fellow holder comes back, or a new one appears. They compare the sites they share.

Otherwise a peer goes round its sites one at a time, with a pause between each. That gives a steady trickle, never a burst, however much the peer holds.

The more sites a peer holds, the longer a round takes. With ten seconds between checks, 1,000 sites take about three hours and 10,000 about a day. That is acceptable, because the round only has to catch what the three triggers miss, such as a file that went bad on disk.

Ten seconds is a starting figure. By estimate it costs a peer about 150 MB a month.

### What a tool does

Capture fingerprints and difference sketches do the comparing. Both exist on `main` and were tested on recorded runs, where they found the right differences every time without sending full lists.

One iroh-docs document per site would do the comparing, fetching and storing in one tool, as it does for the board. A network could have millions of sites, and how iroh-docs behaves with that many documents is not known. It would need trying before it is chosen.

### Still to decide

- Whether the pause should shrink with the storage a peer offers.
- Whether one iroh-docs document per site is workable.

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
- **Being asleep costs nothing.** The number of holders was chosen knowing that each one is off part of the time.
- **When a holder’s report goes off the board, the remaining holders bring in the next peer.** It is the next one in the site’s ranking with room, and it pulls the site from them.
- **Never knowingly down to one copy.** If only one holder of a site is still answering, the next peer is brought in at once, without waiting for the report to go.
- **A peer that comes back keeps what it had.** It catches up on what it missed and is a holder again.
- **A peer lets go of a site only when two things are true.** It is no longer one of the site’s holders, and the holders have confirmed that they hold everything it holds. Nobody ever drops the last copy.
- **A peer leaving on purpose says so first.** It hands its sites over, then lets go.

### How long a report stays up is a network setting

It is set in hours or days. An absence longer than this costs one copy of that peer’s captures, sent to the peer that stepped in. Coming back moves almost nothing, because the peer kept its disk.

Networks differ. One that expects servers running day and night sets a short time, and reacts to a loss within hours. One whose computers run in office hours sets it long enough that a weekend away moves nothing.

The default is three days, a starting figure that covers a weekend.

A long time is safe because of the rule above. The slow clock applies only while several holders remain.

### Still to decide

- How long a peer waits after confirmation before letting go, so that a holder flickering on and off causes no copying back and forth.

## 11. Joining

**Decided 17 December 2026.** A person installs OWC, says how much storage they offer, and the peer starts helping by itself.

```
 (k310, new) ── opens its invitation: where the board is, and one peer to contact ──▶ (a120)
             ◀── the whole board ──
 (k310) ── posts its report: 200 GiB offered, FI, hours not known yet ──▶ the board

 now everyone sees k310
 (j990) ── "fetch /pricing for me" ──▶ (k310)                               fetching from day one
 (a120) ── "you rank high for example.com, here it is" ──▶ (k310)           filling up, gently
```

- **An invitation carries three things:** where the board is, one peer to contact, and the network’s settings.
- **The owner chooses one thing: storage offered.** The program caps it at what the computer can serve, by a rule for how much CPU and memory a given amount of storage needs. The figures are not known yet. Rough guesses range from 512 MiB of memory for every 100 GiB to 512 MiB for every 10 GiB, and measuring will settle it.
- **The peer does nothing until it has the whole board.** Then it posts its report, and from that moment it is in every ranking.
- **It fetches from day one.** Fetching needs no history, so a newcomer is useful straight away.
- **It starts holding at once, as an extra.** Holders of the sites where it ranks high hand them over at a gentle pace.
- **Nobody lets go because of a newcomer until it counts.** It counts once its usual hours have been measured for a set time. That time is a network setting, with a default of one week. Most people who try something leave again, and this way that costs the network nothing but some upload.
- **One peer is a whole network.** Creating a network is being its first peer. The second peer to join pulls a copy of everything.

### What a tool does

iroh-docs hands a newcomer the board and tells it when it has caught up. Its ticket already holds what an invitation needs: the key to a document and a list of peers to contact. OWC adds the network’s settings.

### What this costs

- Filling a newcomer costs the existing holders upload. If it leaves the next day, that was wasted. The gentle pace bounds how much.
- A newcomer’s storage relieves nobody until it counts. That is the price of not relying on a stranger.

### Still to decide

- How gently a newcomer is filled.
- The rule for how much CPU and memory a given amount of storage needs.

## 12. A site becoming popular

**Decided 17 December 2026.** When many people ask about one site, more peers hold it.

```
 many peers ask about example.com
 (askers) ── questions ──▶ (a120) (j990) (c771)          all three keep answering "busy"

 a120 has been turning askers away for an hour
 (a120) ── "example.com is busy, hold it too" ──▶ (b202)  next in its ranking with room
 (b202) ◀── pulls the captures ── (a120)

 the next asker finds the three busy
 (asker) ── walks on down the ranking ──▶ (b202), which answers
```

- **The first defence is already there.** An asker picks the least busy holder, so the load spreads over all of a site’s holders.
- **A holder counts, for each site, how often it has to say "busy".** The board cannot do this. It shows how busy a peer is, not which site is the cause.
- **When a site has been too busy for long enough, a holder invites more holders.** They are the next peers in the site’s ranking with room, and they pull the site as any new holder does.
- **Askers need nothing new.** If every holder is busy, they walk on down the ranking. Extra holders are always the next peers there.
- **When the site has been quiet for long enough, the extra holders let go,** last one first. As in section 10, a peer lets go only once the others confirm they hold everything.

Popular sites end up with more copies, which also makes them safer.

This does not help a short burst. Copying a site takes longer than ten busy minutes, so during a burst askers are told "busy, try again shortly". Each extra holder costs one more copy of the site and the upload to make it.

### The settings

How readily a network adds holders is its own choice. The network’s settings hold five plain numbers, for those who want control. The figures are starting guesses.

| Setting | Default |
|---|---|
| A site is too busy when its holders turn away more than this share of askers | 10% |
| Holders are added after a site has been too busy for | 1 hour |
| Holders added at a time | 1 |
| An extra holder lets go after the site has been quiet for | 3 days |
| Most extra holders per site | 5 |

The desktop app can hide the last four behind three levels:

| | Sparing | Balanced | Generous |
|---|---|---|---|
| Added after too busy for | 6 hours | 1 hour | 10 minutes |
| Added at a time | 1 | 1 | 2 |
| Lets go after quiet for | 1 day | 3 days | 2 weeks |
| Most extra holders per site | 2 | 5 | 10 |
| Favours | storage | neither | speed |

"Too busy" is measured in askers turned away because that is per site and easy to picture. How hard a computer is working is not per site.

## 13. Network settings

A network’s settings are stored as plain numbers, for those who want control. The desktop app can offer simpler choices that set several numbers at once. Everything else is decided by the algorithm and is the same in every network.

Changing which settings exist, or what one of them means, is a change to the program and raises the version. Changing the value of a setting is not. A network does that for itself, within a version.

| Setting | Default | Section |
|---|---|---|
| How sure the network wants to be of reaching a capture | 99% of the week | 6 |
| How long a peer report stays up | 3 days | 10 |
| How long a newcomer is measured before it counts as a holder | 1 week | 11 |
| A site is too busy when its holders turn away more than this share of askers | 10% | 12 |
| Holders are added after a site has been too busy for | 1 hour | 12 |
| Holders added at a time | 1 | 12 |
| An extra holder lets go after the site has been quiet for | 3 days | 12 |
| Most extra holders per site | 5 | 12 |
| The network switches to a new version this long after two thirds of the board have it | 1 day | 14 |
| An out-of-date peer is treated as gone after | 2 weeks | 14 |

### Still to decide

- Who can change a network setting once the network exists, and how the change reaches every peer.

## 14. Upgrading

**Decided 17 December 2026.** When most peers have a new version, the network switches to it. Peers that have not upgraded are told to, and are given time.

```
 version 13 comes out. The network runs as 12.

 peers upgrade one by one       an upgraded peer still behaves as 12, so nothing changes yet

 more than two thirds on 13     every peer sees this on the board.
                                A day later, the network runs as 13.

 f400 is still on 12            it keeps what it holds and hands it over when asked,
                                but takes no new captures, answers no questions, runs no crawls.
                                Its owner is told to upgrade.

 two weeks later, still on 12   f400 is treated as gone, and others take over its sites

 f400 upgrades                  it catches up like any peer that comes back
```

- **An upgraded peer keeps behaving as the network’s version** until the network switches. Upgrading early never breaks anything.
- **The switch comes a set time after two thirds is reached.** Every peer can see it coming on the board, so they all switch together. The time is a network setting, with a default of one day.
- **An out-of-date peer is frozen, not dropped.** It keeps its captures and hands them to other holders, so nothing has to be copied in a hurry. It does nothing new.
- **After a set time it is treated as gone.** Section 10 then applies. Others take over its sites, and when it upgrades it catches up without losing its disk. The time is a network setting, with a default of two weeks.
- **Its owner can still ask questions.** The peer passes them to an up-to-date peer.

### What this costs

- Each release carries the previous version’s behaviour, including its parser. Otherwise an upgraded peer could not keep behaving as the network’s version while it waits.
- If the parser changed, every holder rebuilds its tables at the switch. That is computing, not traffic. Upgraded peers can prepare the new tables beforehand, so the switch itself is quick.
- A network takes versions in order. A peer two versions ahead of its network has to wait.

### Still to decide

- Whether a peer may upgrade itself, or only tell its owner.
