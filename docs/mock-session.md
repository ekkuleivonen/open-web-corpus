# Open Web Corpus: Mock Terminal Session

*This is an imaginary session with the planned network, not a tutorial. All identities, counts, timings and output are invented. Some commands and corpus queries work locally today; others, including `stats`, `remove`, `peer add`, `peer leave` and code-based joining, do not. The interactive joining prompts and distributed answers below are illustrative. Use [getting started](getting-started.md) for commands you can run.*

Three words used throughout:

- A **site** is a registered domain, such as `example.com`. Each host name under it, such as `shop.example.com`, is a **host**.
- A **page** is one address on a host that has at least one unflagged capture, whose latest unflagged capture is not a redirect.
- A **capture** is one fetch of one page. A page has many captures over time.

## 1. Install and ask to join

```
$ owc peer join
Open Web Corpus 0.1

Network to join [example-net, a fictional network]:
  (press Enter to accept, or paste another network's address)
>

This network honours robots.txt.
Your computer will fetch public web pages for the network.
  - The sites it fetches, and other members' computers, will see this computer's network address.
  - A site may block that address, or show it more "prove you are human" checks. Everyone who
    shares this connection would get them too.
  - A complaint from a site goes to whoever provides this connection.

What will this computer offer? Press Enter to accept each default.
  storage    [100 GB]: 200
  bandwidth  [50 GB per day]:
  cores      [4]:
  memory     [8 GB]: 2
      example-net needs at least 4 GB of memory.
  memory     [8 GB]: 8

With these, this computer will fetch from about 5 sites at once.

Which sites may this computer fetch and keep? 0 means no minimum.
  sites that at least this many members asked for  [0]:
This computer will work on every site. Your own crawl requests always run on your own computers.

A note for the admins, who you are or why you want to join (optional, up to 280 characters):
> Ana from the data journalism course at Tampere. I want to track how cities word their AI policies.

Created your member key in ~/.local/share/owc/networks/example-net/member.key. Keep a copy somewhere safe:
whoever holds it is you, and it cannot be replaced.
  your member id            member-4be2…91c0
  this computer's peer id   peer-7f3a…c21e
Other peers can call this computer: your router opened a port when asked.
Access request sent to example-net. Run `owc status` to see when it is approved.
```

The network suggests defaults and shows a minimum if you offer less. Only admins receive your note. Check `owc status` for approval.

## 2. Approved

```
$ owc status
network     example-net (413 members, 1,120 peers)
member      member-4be2…91c0, approved
peers       1
this peer   peer-7f3a…c21e, open
offering    200 GB storage, 50 GB per day, 4 cores, 8 GB memory
sites       every site
doing now   crawling 3 sites, holding 0.2 GB, 0 queries answered today
done so far 0.2 GB stored, 310 captures made
crawls      none
```

Other members can see which peers belong to you.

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

`captures` counts failed fetches too.

## 4. What tables are there?

```
$ owc sql "SHOW TABLES"
hosts  pages  captures  documents  links  dom  json  csv
peers  members  crawl_requests  leases  removals  removed_captures

$ owc sql "DESCRIBE dom"
column             type     meaning
capture_id         text     the capture this node came from
node_index         integer  place in document order
parent_index       integer  node_index of the enclosing node
subtree_end_index  integer  node_index of the last node inside this one
sibling_index      integer  place among its siblings
depth              integer  how deep in the tree
kind               text     document, element, text, comment ...
name               text     h1, p, a, td ... for an element, and a doctype's name
namespace          text     the namespace an element belongs to
value              text     what a text, cdata or comment node holds
attributes         map      an element's attributes
text_direct        text     the text directly under this node
text               text     the text of everything inside it
text_start         integer  where its text begins in the page's text
text_end           integer  where its text ends
```

Join to `pages` on `capture_id` for the latest unflagged pages.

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
$ owc sql "SELECT flags, count(*) FROM captures WHERE host = 'shop.example.com' GROUP BY flags"
flags                      count
[]                         2,430
["http_error"]               104
["http_error","blocked"]      18
(3 rows, 0.4 s)

$ owc sql "SELECT peer, count(*) FROM captures WHERE host = 'shop.example.com' GROUP BY peer"
peer              count
peer-19bd…77a0    1,830
peer-e402…1c9f      722
(2 rows, 0.6 s)

$ owc sql "SELECT observed_at, flagged, byte_length FROM captures WHERE url = 'https://shop.example.com/pricing' ORDER BY observed_at"
observed_at       flagged  byte_length
2026-10-02 08:14  false         41,203
2026-11-03 19:40  false         41,977
2026-12-06 11:58  false         44,510
(3 rows, 0.3 s)
```

Eighteen responses were bot challenges. The 812 pages cover only part of the shop. The three captures of one page come from different crawls.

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

When storage fills up, new requests wait and running crawls pause. Repeat a request to collect another version.

## 8. Why is it waiting?

There is no separate capacity table. It is one query on `peers`.

```
$ owc sql "SELECT sum(storage_offered) AS offered, sum(storage_used) AS used FROM peers WHERE reliable"
offered   used
38.0 TB   37.6 TB
(1 row, 0.1 s)

$ owc sql "SELECT peer, storage_offered, storage_used, cores, online_30d, online_7d, reliable, last_seen FROM peers ORDER BY storage_offered DESC LIMIT 4"
peer             storage_offered  storage_used  cores  online_30d  online_7d  reliable  last_seen
peer-19bd…77a0   2.0 TB           2.0 TB           32  100%        100%       yes       now
peer-a11c…90de   1.0 TB           1.0 TB           16  100%        100%       yes       now
peer-7f3a…c21e   200 GB           0.2 GB            4  7%          29%        no        now
peer-e402…1c9f   100 GB           98 GB             4  31%         24%        no        6 hours ago
(4 rows, 0.1 s)
```

Only storage on reliable peers counts here. Two days online is about 7% of the last 30 days.

## 9. Change what you offer

```
$ owc peer offer --storage 500GB
Now offering 500 GB storage.
```

## 10. A site few peers will work on

```
$ owc crawl 'tiny-blog.example/*'
tiny-blog.example is not in the corpus, and you are the first member to ask.
Crawl requested: every page on that host.

$ owc status
...
crawls      tiny-blog.example  crawling   212 pages captured, 40 pending; 2 copies of 3

$ owc sql "SELECT count(DISTINCT requested_by) AS asking_members FROM crawl_requests WHERE site = 'tiny-blog.example'"
asking_members
             1
(1 row, 0.1 s)
```

Your own requests always qualify. Other peers’ [site minimums](glossary.md#site-minimum) can leave a site with fewer copies.

## 11. Which sites this computer works on

```
$ owc peer offer --asking-members 3
This computer now works only on sites that at least 3 members have asked for.
Your own crawl requests still run here.
It holds parts of 4 sites that no longer qualify. It gives up each one once another peer has it.
```

Each member counts once. Zero means no minimum.

## 12. Leaving

```
$ owc peer leave
You are leaving example-net.
  - This computer holds parts of 41 sites. 3 of them have too few copies elsewhere, and are copied to another peer first.
  - No other peer is willing to hold small-forum.example. It leaves the network with this computer.
  - The port your router opened for OWC will be closed.
  - The network's data stays on this computer in ~/.local/share/owc/networks/example-net/ and is no longer shared or updated.
Leave? [y/N] y
Copied 3 parts. Closed the port. Left example-net.

$ owc network create my-lab
Started a network of one. You are its first owner.
Edit its rules and settings with `owc network edit`, then share its address so others can ask to join.
```

Check for parts with no other willing holder before leaving.

## 13. The admin's side

Admins use the `owc member` family of commands, and `owc remove`.

```
$ owc member requests
member             asked         note
member-4be2…91c0   2 hours ago   Ana from the data journalism course at Tampere. I want to track how cities…

$ owc member approve member-4be2…91c0
Approved. The member will see it in `owc status`.
```

Removing content. Only admins can, and one admin acts alone:

```
$ owc remove --page https://forum.example.net/thread/9912 --note "A private person's home address"
Removed the page and all 4 of its captures. It will not be fetched again.

$ owc remove --capture cap-88e1…03bb
$ owc remove --host leaks.example.net

$ owc sql "SELECT target, target_kind, removed_by, removed_at FROM removals WHERE target_kind = 'page' AND removed_by = me()"
target                                  target_kind  removed_by         removed_at
https://forum.example.net/thread/9912   page         member-c3f0…5d21   2026-12-08 10:02
(1 row, 0.1 s)
```

Watching for a member whose crawl requests keep leading to removals:

```
$ owc sql "SELECT requested_by, count(DISTINCT removal_id) AS removals FROM removed_captures GROUP BY requested_by ORDER BY removals DESC LIMIT 3"
requested_by        removals
member-5c1d…e7a2          14
member-83aa…10f4           1
member-a11c…90de           1
(3 rows, 0.2 s)

$ owc member remove member-5c1d…e7a2
Removed from example-net, with their 2 peers.
```

Clearing out members who are gone:

```
$ owc sql "SELECT member, max(last_seen) AS last_seen FROM peers GROUP BY member HAVING max(last_seen) < now() - INTERVAL '90 days'"
member             last_seen
member-0d55…b3f1   2026-08-14 07:20
(1 row, 0.1 s)

$ owc member remove member-0d55…b3f1
Removed from example-net, with their 1 peer.
```

Making a reliable member an admin, after reading what they have done:

```
$ owc sql "SELECT count(*) AS crawl_requests, min(requested_at) AS first FROM crawl_requests WHERE requested_by = 'member-a11c…90de'"
crawl_requests  first
           212  2026-03-02 14:11
(1 row, 0.2 s)

$ owc member make-admin member-a11c…90de
member-a11c…90de is now an admin of example-net.
```

Count removals, not captures: removing one host may delete thousands of captures.

## 14. The owner's side

```
$ owc member remove-admin member-83aa…10f4
member-83aa…10f4 is no longer an admin of example-net.

$ owc member make-owner member-a11c…90de
member-a11c…90de is now an owner of example-net. Owners cannot be removed. They can only step down.

$ owc member step-down
You are no longer an owner of example-net. You are still an admin.
```

Only an owner can grant ownership or revoke an admin role.

## 15. Adding a second computer

On the computer you already use:

```
$ owc peer add
On the other computer, run:   owc peer join --code 7F3K-92QD
The code works once, for the next 10 minutes.
```

On the new one:

```
$ owc peer join --code 7F3K-92QD
  storage    [100 GB]: 1000
  ...
This computer's peer id: peer-c7d0…4e18
It is now one of your peers and holds a copy of your member key. No approval is needed.
Other peers cannot call this computer. It keeps a line open to 3 peers that can be called.
```

Back on the first:

```
$ owc status
network     example-net (413 members, 1,121 peers)
member      member-4be2…91c0, approved
peers       2
              peer-7f3a…c21e   this one   online   open       200 GB   crawling 3 sites
              peer-c7d0…4e18              online   not open   1.0 TB   crawling 1 site
...
```

The code transfers your member key. Protect both computers: either can act as you.

## 16. How the connections are doing

```
$ owc stats --24h
peers                1,121: 402 open, 588 easy, 131 hard
direct connections   between peers that are not open: 71% at the first try, 74% after retries
reads and copies     1.2 tries on average before a holder answered
open peers           carried 38% of the data that moved
reliable peers       374 of 1,121; the lowest was online 97% of the last 30 days and 99% of the last 7
```

The last line shows the availability of the lowest-ranked [reliable peer](glossary.md#reliable-peer).
