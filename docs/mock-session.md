# Open Web Corpus: Mock Terminal Session

*Nothing here is built. This is a picture of what a member and an admin would type and see. Command, table and column names are working names, and every number is made up. The notes under each scene say which guesses matter most.*

Three words used throughout:

- A **site** is a registered domain, such as `example.com`. Each host name under it, such as `shop.example.com`, is a **host**.
- A **page** is one address on a host. The network knows of it once a link to it is found.
- A **capture** is one fetch of one page. A page has many captures over time.

## 1. Install and ask to join

```
$ owc init
Open Web Corpus 0.1

Network to join [owc-main, the main network]:
  (press Enter to accept, paste another network's address, or type "new" to start your own)
>

owc-main does not honour robots.txt. Your computer will fetch public web pages for the network.
  - The sites it fetches, and other members' computers, will see this computer's network address.
  - A site may block that address, or show it more "prove you are human" checks. Everyone who
    shares this connection would get them too.
  - A complaint from a site goes to whoever provides this connection.

What will this computer offer? Press Enter to accept each default.
  storage    [100 GB]: 200
  bandwidth  [50 GB per day]:
  cores      [4]:
  memory     [8 GB]: 2
      owc-main needs at least 4 GB of memory.
  memory     [8 GB]: 8

With these, this computer will fetch from about 5 sites at once.


Created your member key in ~/.owc/member-key. Keep a copy somewhere safe:
whoever holds it is you, and it cannot be replaced.
  your member id            member-4be2…91c0
  this computer's peer id   peer-7f3a…c21e
Other peers can call this computer: your router opened a port when asked.
Access request sent to owc-main. Run `owc status` to see when it is approved.
```

*Guesses: the risks are said before anything is sent. Setup asks only for hardware and bandwidth, and works out the rest. The defaults and the minimums both come from the network you connect to. Only the defaults are shown. A minimum appears only when you go below it. The member key is made with the first peer, and the member id and the group id are made from it. There is no email: `owc status` is how you hear back.*

## 2. Approved

```
$ owc status
network     owc-main (413 members, 1,120 peers)
member      member-4be2…91c0, approved
group       group-52c1…0b7e, 1 peer
this peer   peer-7f3a…c21e, open
offering    200 GB storage, 50 GB per day, 4 cores, 8 GB memory
doing now   crawling 3 sites, holding 0.2 GB, 0 queries answered today
done so far 0.2 GB stored, 310 captures made
crawls      none
```

*Guesses: your peer starts working the moment you are approved. The member line is you, and the group is your computers. Nobody else can tell that the two belong together. Your own crawl requests are listed here, and scene 7 shows that. There is no budget for crawl requests yet.*

## 3. First look

```
$ owc sql "SELECT site, host, pages, captures, last_observed_at FROM hosts ORDER BY pages DESC LIMIT 5"
site              host                    pages   captures  last_observed_at
gov.uk            www.gov.uk            610,033  1,244,870  2026-12-06 03:40
ycombinator.com   news.ycombinator.com  150,000    150,088  2026-12-01 22:31
python.org        docs.python.org        48,210     96,432  2026-12-04 09:12
stripe.com        stripe.com             21,877     21,877  2026-11-30 17:05
example.com       shop.example.com          812      2,552  2026-11-03 19:40
(5 rows, 2.1 s)
```

*Guesses: one row per host, with the site it belongs to. "pages" counts addresses with at least one complete capture, and "captures" every fetch, failed ones included. `hosts` describes finished crawls: a crawl still running shows up in `crawl_requests`, not here.*

## 4. What tables are there?

```
$ owc sql "SHOW TABLES"
hosts  pages  captures  links  dom  json  csv  unparsed
peers  members  crawl_requests  flags  principles  votes  removed_captures

$ owc sql "DESCRIBE dom"
column             type     meaning
capture_id         text     the capture this node came from
node_index         integer  place in document order
parent_index       integer  node_index of the enclosing node
subtree_end_index  integer  node_index of the last node inside this one
sibling_index      integer  place among its siblings
depth              integer  how deep in the tree
kind               text     element, text, comment ...
name               text     h1, p, a, td ... for an element
namespace          text     for XML
value              text     for a text or comment node
attributes         map      an element's attributes
text_direct        text     this node's own text
text               text     the text of everything inside it
```

*Guesses: `dom`, `links`, `json`, `csv` and `unparsed` are keyed by capture and hold every capture. Joining to `pages` on `capture_id` gives the latest complete version of each page.*

## 5. A real question

```
$ owc sql "
  SELECT p.host, count(*) AS matches
  FROM dom d
  JOIN pages p USING (capture_id)
  WHERE p.host IN ('stripe.com', 'shop.example.com')
    AND d.name = 'h2' AND d.text ILIKE '%pricing%'
  GROUP BY p.host"
host               matches
stripe.com              14
shop.example.com         1
(2 rows, 3.8 s)
```

## 5b. When the data cannot be reached

```
$ owc sql "SELECT count(*) FROM dom d JOIN pages p USING (capture_id) WHERE p.host = 'docs.python.org' AND d.name = 'code'"
ERROR: no peer holding 3 of the 41 parts of python.org could be reached.
Nothing was returned. Try again later.
```

*A query fails loudly instead of returning part of an answer.*

## 6. How much should I trust that 1?

Nothing was attached to the answer, so you ask.

```
$ owc sql "SELECT is_complete, error, count(*) FROM captures WHERE host = 'shop.example.com' GROUP BY is_complete, error"
is_complete  error        count
true                      2,430
false        http_error     122
(2 rows, 0.4 s)

$ owc sql "SELECT peer, count(*) FROM captures WHERE host = 'shop.example.com' GROUP BY peer"
peer              count
peer-19bd…77a0    1,830
peer-e402…1c9f      722
(2 rows, 0.6 s)

$ owc sql "SELECT observed_at, is_complete, byte_length FROM captures WHERE url = 'https://shop.example.com/pricing' ORDER BY observed_at"
observed_at       is_complete  byte_length
2026-10-02 08:14  true              41,203
2026-11-03 19:40  true              41,977
2026-12-06 11:58  true              44,510
(3 rows, 0.3 s)
```

*Guesses: coverage is read from `captures`: what was fetched, and whether each fetch was complete. Each capture names the peer that fetched it. The third query shows one page with three captures, one per crawl. The host's 812 pages come from a crawl that is far from all of the site, and `crawl_requests` shows whether one is still running.*

## 7. Ask for a site

```
$ owc crawl '*.example.org/*'
example.org is not in the corpus.
Crawl requested: every page on every host of example.org.

$ owc crawl 'en.wikipedia.org/wiki/Category:*' --from en.wikipedia.org/wiki/Special:Categories --limit 30000
Crawl requested: en.wikipedia.org/wiki/Category:*, starting from Special:Categories, up to 30,000 pages.

$ cat crawl-requests.txt
example.com/hello/* --limit 100
example.com/world/* --limit 100
example.com/foo/bar/12

$ owc crawl --file crawl-requests.txt
Crawls requested for 3 patterns on 1 site.

$ owc status
...
crawls      example.org        paused     1,140 pages captured, 2,900 pending; the network is short of storage
            wikipedia.org      waiting    the network is short of storage
            example.com (3)    waiting    the network is short of storage

$ owc sql "SELECT pattern, requested_by, state, captured, pending FROM crawl_requests WHERE site = 'example.org'"
pattern           requested_by       state    captured  pending
*.example.org/*   member-4be2…91c0   paused      1,140    2,900
(1 row, 0.3 s)
```

*Guesses: `crawl_requests` is a table any member can query, and it is where a crawl's progress and pending pages are shown. A crawl request is always an address pattern, where `*` matches anything, with an optional limit. A pattern with no `*` is a single page. A file holds one pattern per line. When the network is full, new crawl requests wait and running crawls pause. The page named with `--from` is fetched only to find links, and is not kept. To crawl example.org again next month, you run the same command again.*

## 8. Why is it waiting?

There is no separate capacity table. It is one query on `peers`.

```
$ owc sql "SELECT sum(storage_offered) AS offered, sum(storage_used) AS used FROM peers WHERE reliable"
offered   used
38.0 TB   37.6 TB
(1 row, 0.1 s)

$ owc sql "SELECT peer, storage_offered, storage_used, cores, online_share, reliable, last_seen FROM peers ORDER BY storage_offered DESC LIMIT 4"
peer             storage_offered  storage_used  cores  online_share  reliable  last_seen
peer-19bd…77a0   2.0 TB           2.0 TB           32  100%          yes       now
peer-a11c…90de   1.0 TB           1.0 TB           16  100%          yes       now
peer-7f3a…c21e   200 GB           0.2 GB            4  100%          no        now
peer-e402…1c9f   100 GB           98 GB             4   31%          no        6 hours ago
(4 rows, 0.1 s)
```

*Guesses: `peers` has one row per peer, with what it offers and uses and how much of the time it is online. What counts for "full" is the storage of reliable peers, the ones online nearly all the time. A new peer is not counted as reliable until it has been online for a while. `owc status` already said in words what the network is short of.*

## 9. Change what you offer

```
$ owc offer --storage 500GB
Now offering 500 GB storage.
```

## 10. Flag something

You can flag one capture, a page, or a whole host. A flag carries one claim, by its number, and an optional note.

```
$ owc claims
 #  claim
 1  Sexual material involving children
 2  Intimate material about a person, published without their consent
 3  Its purpose is to get a named private person hurt
 4  Instructions for killing many people
 5  Personal information about the private person asking
 6  A business or public figure wants it gone

$ owc flag --page https://forum.example.net/thread/9912 --claim 5 \
      --note "My home address, posted without my consent"
Flagged the page and all 4 of its captures under claim 5.
231 of 413 members' principles are for removal under claim 5. Removed.

$ owc flag --capture cap-88e1…03bb --claim 5        # one capture only
$ owc flag --host leaks.example.net --claim 3       # everything from a host
```

*Guesses: one claim per flag. The note is free text, at most 280 characters. If two claims apply, that is two flags. A flag acts at once: under a claim most members are for, the content is removed immediately and for good.*

## 11. Look at a vote

```
$ owc sql "SELECT target, claim, state, votes_for, votes_against, members FROM flags WHERE flagged_by = me()"
target                                  claim  state    votes_for  votes_against  members
https://forum.example.net/thread/9912       5  removed        231            182      413
(1 row, 0.1 s)

$ owc sql "SELECT member, verdict FROM votes WHERE flag_id = 'flag-2c70…e9' LIMIT 3"
member             verdict
member-83aa…10f4   for
member-a11c…90de   for
member-0d55…b3f1   against
(3 rows, 0.1 s)
```

*Guesses: votes are computed from each member's published principles, so members whose peers are asleep count and the result is immediate. For and against add up to the number of members, however many peers each one runs. 231 of 413 is more than half, so the page was removed. The columns are `votes_for` and `votes_against` because `for` alone is a reserved word in SQL.*

## 12. How you vote

```
$ owc principles
 #  claim                                                                yours     network default
 1  Sexual material involving children                                   for       for
 2  Intimate material about a person, published without their consent    for       for
 3  Its purpose is to get a named private person hurt                    for       for
 4  Instructions for killing many people                                 for       for
 5  Personal information about the private person asking                 for       for
 6  A business or public figure wants it gone                            against   against

$ owc principles set 4 against
Claim 4 is now: against. This applies to flags raised from now on.
```

*Guesses: these six claims and their defaults are placeholders for the ones the maintainer will write. "For" always means for removal.*

## 13. Leaving

```
$ owc leave
You are leaving owc-main. Its data stays on this computer in ~/.owc/networks/owc-main/ and is no longer shared or updated.
Leave? [y/N] y

$ owc init --network new
Started a network of one. You are its first admin.
Write its rules and settings in ~/.owc/networks/<name>/network.toml, publish them with `owc network publish`, then share its address so others can ask to join.
```

## 14. The admin's side

Admins use the `owc members` family of commands.

```
$ owc members requests
group             offers                             asked
group-52c1…0b7e   200 GB, 50 GB/day, 4 cores, 8 GB   2 hours ago

$ owc members approve group-52c1…0b7e
Approved. The member will see it in `owc status`.
```

Watching for a member whose crawl requests keep leading to removals:

```
$ owc sql "SELECT requested_by, count(DISTINCT flag_id) AS flags FROM removed_captures GROUP BY requested_by ORDER BY flags DESC LIMIT 3"
requested_by        flags
member-5c1d…e7a2       14
member-83aa…10f4        1
member-a11c…90de        1
(3 rows, 0.2 s)

$ owc members remove member-5c1d…e7a2
Removed from owc-main.
```

Sharing the admin role, so the maintainer can leave:

```
$ owc members make-admin member-a11c…90de
member-a11c…90de is now an admin of owc-main.
```

*Guesses: `removed_captures` has one row per removed capture and crawl request. The query counts flags, not captures, because one flag on a whole host removes thousands of captures. Removing a member is an admin action, not a vote. An admin sees a newcomer's group id and what it offers, and signs their member id without seeing it. A removed member's peers stay in the network, because nobody knows which group is theirs.*

## 15. Adding a second computer

On the computer you already use:

```
$ owc peers add
On the other computer, run:   owc init --code 7F3K-92QD
The code works once, for the next 10 minutes.
```

On the new one:

```
$ owc init --code 7F3K-92QD
  storage    [100 GB]: 1000
  ...
This computer's peer id: peer-c7d0…4e18
It has joined your group and holds a copy of your member key. No approval is needed.
Other peers cannot call this computer. It keeps a line open to 3 peers that can be called.
```

Back on the first:

```
$ owc status
network     owc-main (413 members, 1,121 peers)
member      member-4be2…91c0, approved
group       group-52c1…0b7e, 2 peers
              peer-7f3a…c21e   this one   online   open       200 GB   crawling 3 sites
              peer-c7d0…4e18              online   not open   1.0 TB   crawling 1 site
...
```

*Guesses: the new computer makes its own peer key, and its membership pass names your group id. The code also carries your member key across, so you can query and flag from either computer. Whoever holds one of them is you, so both have to be kept safe. You still have one vote.*

## 16. How the connections are doing

```
$ owc stats --24h
peers                1,121: 402 open, 588 easy, 131 hard
direct connections   between peers that are not open: 71% at the first try, 74% after retries
reads and copies     1.2 tries on average before a holder answered
open peers           carried 38% of the data that moved
```

*Guesses: these are the four numbers a network watches about its connections. Open, easy and hard are placeholders for how a peer can be reached.*

## What this session does not show

- An AI agent. It would run exactly these commands.
- Any background activity. Crawling, storing and answering other members' queries happen without the member doing anything.
