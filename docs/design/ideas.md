# Ideas for the ranking

Apart from some of the [facts](#facts-a-peer-could-announce) at the end, nothing on this page is built. It holds proposals and open questions for the [board and ranking](ranking.md), which describes what the program does today. Section numbers refer to that page. Building any of this starts with [an agreed issue](../../CONTRIBUTING.md#how-we-decide-what-to-build).

## A site becoming popular

**Proposed 17 December 2026. Still open.** When many people ask about one site, more indexers could answer for it. Nothing here adds archive copies. The difficulty is that the board does not say which site is busy, so the first [principle](../principles.md) puts this proposal in question.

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

## Contributing to a site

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
- **[A site becoming popular](#a-site-becoming-popular).** Extra holders for a busy site come from its contributors.
- **Sections 7, 9 and 15.** A crawl started by hand is dispatched, kept and answered inside the fleet that started it, not by the site’s dispatcher and holders. How that works is not decided.

### What this costs

- If a peer report names a peer’s sites in the clear, everyone in the network can see which sites a fleet contributes to.
- A site that only one fleet cares about has copies on that fleet alone.
- Someone who wants 5,000 sites contributes to 5,000 sites.

### Still to decide

- How a peer report names the sites a peer contributes to, when there are thousands of them.
- Where the list of every site comes from. Today nobody holds one, as section 8 says.
- What else a site shows to everyone: countries, usual hours, disk and compute used, and how fresh it is.
- What happens to a site’s copies when its contributors leave.
- Who may register a crawl for a site, how a crawl started by hand is kept inside one fleet, and how it fits beside [how often a page is fetched](#how-often-a-page-is-fetched).

## How often a page is fetched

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
- **Only "not found" counts:** the answers 404 and 410. A timeout or a server error is the site’s trouble and not the page’s. Such an attempt is not an answer, so the address stays due, and the dispatcher slows down for the site as section 15 sets out.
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
- **Section 15.** The frontier holds what is due for the sites a network collects, not only the addresses of unfinished crawls. How a crawl, and the freshness it may ask for, fits beside the target is not decided.

### What this costs

- Every visit adds a capture, so a site’s history grows even when its pages do not change.
- A site with more pages than its pace can fetch within the target is never as fresh as the target says.
- A broken link that stays on a site is tried every time the target comes round.

### Still to decide

- How soon an address is tried again after an attempt that got no answer.
- How a page that has not changed is kept, so that the same bytes are not stored again.
- What stops a site that never ends, such as a calendar, from crowding out its older pages.
- Whether the target later varies by page: sooner for a page that changed last time, later for one that did not.

## Smaller ideas

- **Choose fetchers by IP country.** This would restrict only fetchers, not holders.
- **Drop repeats.** A holder would drop an incoming capture when it already has one of the same address with the same content from the last 60 minutes.
- **Choose a crawl’s depth and freshness.** A crawl could skip a fetch if a recent enough capture already exists.
- **Follow links more than one step into other sites.** This could queue a lot of addresses.

## Open questions

### One ranking

- What happens to a peer whose disk is later taken by other things. Its offer says it has room that it does not have, so it refuses files and those copies wait.
- How slow relayed peers really are and how many there are. The weights for connections are a first guess.

### Asking a question

- How asking all peers with tables holds up in a large network.
- Whether the library can carry on past a peer that stops, so the question need not start again.

### Keeping copies the same

- Whether to adjust the [size and age targets](../running-a-peer.md#how-holders-keep-a-site) for sealing chunks.
- Whether the pause should shrink with the storage a peer offers.

### Computers coming and going

- How long a peer waits after confirmation before letting go, so that a holder flickering on and off causes no copying back and forth.

### Joining

- How gently a newcomer is filled.

### Upgrading

- When others take over the sites of a peer that stays on an older version. It keeps renewing its report, so today it stays a holder. The stay-up time could run from another moment. One candidate is the release date carried inside the newer version, which is the same on every upgraded peer.
- Who holds the key that signs releases.

### Separate rankings

- Where to compress each capture so that it is compressed only once. In the first try every holder compressed every capture itself.
- What a holder does after it stops in the middle of a group.

### The frontier

- Whether robots rules are read, and with which library.
- How a crawl’s budget is shared between sites.
- Whether a site’s pace also follows what the site itself says, such as its robots rules.
- Whether the pace is for a site or for each host inside it.
- When the link between a capture and a crawl is removed from the tables.

## Facts a peer could announce

These are candidates for the peer report, not a proposal to collect everything. Some are already in the [peer report](ranking.md#3-peer-report).

- **Changes** is how often the fact moves. A fact every peer must agree on has to move slowly.
- **Others can check** says whether another peer can observe the fact for itself, or has to take the peer’s word.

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
| C8 | Measured read speed of the disk. On the board only as a [disk level](ranking.md#the-disk-level), fast or slow | Who answers SQL fastest | Rarely | Partly, by timing replies |
| C9 | Measured upload speed | How long a copy or a repair takes | Daily | Yes, by timing a transfer |
| C10 | Measured download speed | How fast it can fill up or catch up | Daily | Yes, by timing a transfer |
| C11 | How it reaches its neighbours: directly, through a relay or a mix. On the board as a [steady connection](ranking.md#the-steady-connection) | Relayed transfers are usually slower and use someone else’s relay | Daily at most | Partly, by connecting |
| C12 | Metered connection, and allowance left this month | Whether to send it repair traffic | Daily | No |
| C13 | Jobs a peer would accept | Which kinds of work to offer it | Rarely | Partly: it refuses other work |
| C14 | Free work slots and queue length | Whom to ask this second | Seconds | Yes: it answers that it is busy |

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
