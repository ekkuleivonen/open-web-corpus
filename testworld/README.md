# Test world

The [test server](../testserver/README.md), a home router and a peer that runs the real `owc`, on a fake internet inside Docker. It is started in the background, acted on by hand, and used by tests of the program as shipped.

The tests of single parts, such as the fetcher and the crawl, do not use it. They run on your own machine with `make test`, and need no Docker.

```
  laptop-1  ─────────  router-1  ─────────  server
  192.168.1.11         192.168.1.1          30.77.0.10
                       30.77.0.20

      the home network        the fake internet
```

- **`server`** is the test server, on port 80. Every test name leads to it.
- **`router-1`** is a home router. It passes its peers' traffic on to the fake internet under its own address, and drops what nobody inside asked for.
- **`laptop-1`** is a peer. It holds `owc` as built from your working tree, creates a network of one with `owc network create --yes --no-start` on first start, runs `owc peer run`, and reaches the fake internet only through its router.

Use `world.join(peer, ticket, "--no-start")` in tests. It redirects the invitation to `owc join --stdin --yes --no-start`, not into command arguments or the command log.

For shorter runs, set `world.test_settings` before creating or joining the network, for example `world.test_settings = {"max_age_seconds": 8}`. The test world passes this as `OWC_TEST_SETTINGS` to every peer command, including restarts. Change it before starting a peer to give that peer other values, such as `{"data_centre": True}`. See [Contributing](../CONTRIBUTING.md#choose-checks) for the available values.

The running world's networks are isolated from the real internet and your machine. Building the image and `owc` can download dependencies. The archive test queries two captures before sealing, then uses `warcio` to seek to both responses independently and check their gzip bodies, record links and repeated headers without fetching again.

`make world-test TEST=test_board` compares boards as the network grows to one, four and ten peers, including a laptop behind the router. Add `PEERS=50` to grow to fifty. It checks a newcomer’s board, changes an offer, cuts a peer off, reconnects it without new contacts and kills and restarts it. To check expiry it stops the peer and advances the peers’ wall clocks together with `libfaketime`. It does not change the host clock, the monotonic clock or the two-second comparison interval.

`make world-test TEST=test_reliable_peers` gives five peers uptime records through `uptime_days`. One proves itself and takes over the data while another keeps asking for all of it. Three bad days then move nothing, and five do.

`make world-test TEST=test_more_copies` starts six peers that are on for a third of the time. They hold six copies, and with three of them stopped every question still gets all its rows. Two peers that are always on then join. The number of copies goes down to three, and no file ever has fewer than three copies.

Peers in the other tests of who holds what get a record of always being on. Without one a new peer counts as a laptop, and a small world would keep up to six copies.

`make world-test TEST=test_damage` changes bytes in the sealed chunks of running peers. The chunks are replaced from the next archiver that has them. While nobody has a good copy the damaged files stay, and a displaced archiver keeps its good copy until the others are repaired.

`make world-test TEST=test_connections_and_disks` gives five equal peers connections and disk levels. A direct peer gets more data and work than a relayed one, a slow disk gets fewer tables and more archive, and restarting moves nothing. One peer starts with 1.1 GB of older data, so it tests its real disk, first at rest and then while a large file is written.

`make world-test TEST=test_invitation_contacts` checks who a new peer can reach while the computer that made its invitation is off. Iroh normally looks up a peer’s address from its ID through n0’s DNS server. `world.start_lookup()` runs a small DNS server on `server` instead and points every peer at it. `world.publish(peer)` writes the record that Iroh would have published, with the peer’s address in the test world. There is no relay, so this works for open peers only. The program itself runs with its normal settings.

`make world-test TEST=test_uptime` checks the hours a peer records about itself. It stops a peer, moves the wall clocks on five hours and starts it again. The faked clock does not move the clock that measures running time, so the test cuts the network for some real seconds and checks that they count as off. Last, the peer starts a new network and a new record.

The crawl tests run `owc crawl 'http://big.test/*' --limit 5` on the laptop alone and with an open peer. The server sees five requests in each case. Each address has its own fetch ranking. The dispatcher can also rank first for a fetch.

## What you need

- Docker with Compose, running, and permission to use it.
- Python 3.9 or newer, with nothing to install.
- On Linux, Rust, because `owc` is built on your machine. On a Mac it is built in a container, so Rust is not needed.

`make world-up` checks for these and says what is missing.

## Commands

Run these from the repository root. `make world-up` replaces any world of the same name and deletes its peers' stores. Use a different `WORLD` name to keep an existing session.

```sh
make world-up                                 # start a fresh world in the background
make world-status                             # the test server, the router and the peers
make world-owc ARGS="crawl 'http://big.test/*' --limit 5"
make world-logs                               # what owc printed on each peer
make world-requests                           # what the test server saw
make world-events                             # every peer's logs, joined in time order
make world-kill PEER=laptop-1                 # owc on that peer dies at once, as if the power went
make world-start PEER=laptop-1                # start it again, as it was started before
make world-cut SIDE=laptop-1,open-1           # cut those peers off from every other peer
make world-mend                               # take every cut away
make world-down
make world-test                               # every world test, each in a world of its own
make world-test TEST=crawl_behind_a_router KEEP=1
make world-test TEST=test_archive               # read the sealed WARC independently
make world-test TEST=joins_an_open_peer         # invitation and contributions without an internet relay
```

| Setting | What it does | Default |
|---|---|---|
| `WORLD=name` | Which world a command acts on. Several can be up at once | `default` |
| `PEERS=2` | With `world-up`: how many peers the world has behind the home router (`laptop-1`, ...) | 1 |
| `OPEN_PEERS=1` | With `world-up`: how many peers sit directly on the fake internet (`open-1`, ...) | 0 |
| `ROUTER=upnp` | With `world-up`: router mode: `closed`, `upnp`, `cgnat`, `upnp_blocked`, or `symmetric` | `closed` |
| `PEER=laptop-2` | With `world-owc`, `world-logs`, `world-kill` and `world-start`: which peer | `laptop-1`, and every peer for `world-logs` |
| `SIDE=laptop-1,open-1` | With `world-cut`: the peers on one side of the cut, split by commas or spaces | |
| `OTHER_SIDE=laptop-2` | With `world-cut`: the peers on the other side | every peer not in `SIDE` |
| `WITHOUT_SERVER=laptop-1` | With `world-cut`: peers of either side that lose the test server too | none |
| `ARGS="…"` | With `world-owc`: what to hand to `owc`. It is split the way a shell splits it, so a `*` inside quotes reaches `owc` untouched | |
| `TEST=text` | With `world-test`: run only the tests with this text in their name | every test |
| `KEEP=1` | With `world-test`: leave the world of a failed test up | |
| `BUILD=container` | Build `owc` in a container, or with `BUILD=host` on your machine | `host` on Linux, `container` elsewhere |

Good to know:

- **Commands print what they ran underneath,** each line starting with `$`. Invitations are omitted from the logs. `world-owc` and `world-requests` also print the line a test would use for the same thing.
- **Test names work as written,** such as `http://big.test/`. They need `http://` in front, because a pattern without a scheme means `https` and the test server speaks only `http`.
- **The dispatcher sets the pace.** Each site starts at up to 10 requests a second and adapts live up to 1,000 requests a second.
- **`world-kill`, `world-start`, `world-cut` and `world-mend` print the line a test would use** for the same thing.
- **The first `make world-up` is slow.** It builds an image for the containers, which takes a minute or two, and on a Mac it builds `owc`, which takes a few minutes. After that a world is up in a few seconds.

## Compare placement in release builds

Run one world at a time from the integration checkout. For example, collect the same six pages on four peers:

```sh
make world-compare SCENARIO=keep WAY=all WORLD=evening
make world-compare SCENARIO=count WAY=holders WORLD=evening
make world-compare SCENARIO=count WAY=holders WORLD=evening OWC_BIN=/absolute/path/to/release/owc
```

`WAY=all` runs one trial of each column in order, then repeats that round four more times. Each release is built once per invocation, before timing any trials. The report gives the commit and executable digest for each build. Pick one to run it alone. The defaults are `SCENARIO=count` and `WAY=holders`.

The `origin-main` baseline must be OWC 0.1.30 or later. Earlier versions ignore the setting to seal chunks after eight seconds, so the comparison stops before the first trial.

| `WAY` | Program and placement |
|---|---|
| `origin-main` | Build the local Git reference `origin/main` with Cargo in a temporary source directory. This doesn’t fetch or change your checkout. Refresh the reference first if necessary. Requires a Linux build host. |
| `holders` | Build this checkout. The ranking names each site’s holders. |

For `holders` you can build a different local Git reference with `OWC_REF` instead of checking it out, or supply a **trusted Linux release executable** with `OWC_BIN`. For `holders`, supply the matching release `owc-ranking` beside `OWC_BIN`. The report records its SHA-256; it cannot tell how an arbitrary binary was compiled. Use the same Cargo release settings for the baseline and the integration build.

Use `make world-compare SCENARIO=all DRY=1 WORLD=evening` to check every scenario without starting a large world. By default `DRY=1` runs `origin-main` and `holders` once each. Set `WAY` explicitly to select just one column. `make world-compare SCENARIO=questions DRY=1 WAY=all WORLD=evening` checks just the five questions from a separate reader. Reduced runs use at most four peers (five for `change` and remote questions), 12 pages for `big` and `fetch`, 10 for `small` and `live`, and eight for `join`. These are checks of the setup, not comparison results. Dry trials record each peer container’s peak memory in bytes where cgroup v2 exposes it. This includes the tools running inside that container.

`SCENARIO=all` without `DRY=1` runs full sizes, **including 50 peers**. It runs the shorter workloads before `fetch`, `small` and `big`. Check available memory first. To stop starting trials at a deadline, pass an ISO timestamp with its offset, for example `STOP_AT=2026-12-18T03:00:00+00:00`. The current trial runs to completion. Failed trials stay in the report, and the command finishes the remaining scenarios before returning a failure. Trial wall time includes starting and removing the world, unlike the crawl and question times.

Keep `WORLD` the same for a comparison. Each run gets fresh containers and empty stores. The first run saves just the network record, peer and fleet keys and the inviter’s ports under `target/test-world/_members/<WORLD>/`, by network size and layout. **Keep this directory private.** Delete it after finishing both builds. If the saved subnet is busy the trial fails rather than changing the invitation. Worlds in different worktrees have different container names. Concurrent builders should still each set a different `WORLD_IMAGE` (Docker tag). Don’t use `BUILD=container` in two worktrees at once: they share one built program. In one worktree, also set a different `WORLD` and `WORLD_PREFIX` (prefix for `make world-test` names). Don’t run other worlds while measuring. Check available memory and per-peer use before trying 50 peers. Each comparison peer has a 3 GiB Docker ceiling. A peer offers at most half of its available memory and needs to offer 768 MiB to help fetch. Lowering this ceiling can silently change which peers can fetch.

Docker containers do not inherit the build’s memory limit. On a systemd Docker host, `WORLD_CGROUP_PARENT` can name a separately capped system slice for all the world’s services. Arrange the slice and check its limit before starting. To check the full peer count on a short workload, `make world-compare SCENARIO=fetch DRY=pages WORLD=evening` runs both ordinary builds once with **50 peers** and 12 pages. This is not evidence of peak memory on the full workload.

| `SCENARIO` | Peers | Work |
|---|---:|---|
| `alone` | 1 | Collect six pages and count locally. No three-copy time. |
| `keep` | 4 | Collect six pages. |
| `count` | 5 | Collect six pages and ask for the site’s count from another peer. |
| `history` | 5 | Three visits to one saved page. Ask for its history from behind a home router. Four peers have separate closed routers. |
| `cross` | 10 | Follow the test server’s redirect from `status.test` to `other.test`. |
| `big` | 10 | Collect 1,000 pages from one site at the program’s pace. |
| `small` | 10 | One file of 1,000 requests for one page each on 1,000 distinct sites. |
| `fetch` | 50 | Collect 200 pages from one site. Fail if the server sees fewer than two fetching addresses. |
| `join` | 10 | Join captures, DOM rows and documents for 100 pages. Alternate 0.5 CPU and 4 GiB offered disk with 2 CPUs and 256 MiB. CPU is capped by Docker; disk is a contribution limit, not a separate physical device. |
| `live` | 5 | Ask during a 40-page crawl. Linux `tc netem` limits each peer’s outgoing traffic to 10 Mbit/s, adding 40 ms delay and 0.5% loss. Requires host support for netem. |
| `change` | 4 → 5 | Start the fifth peer after collection. Measure until all four know its fleet binding. For `holders`, also check the new placement. |
| `down` | 5 | Kill a peer with an observed WARC copy, ask for the count, then restart it. |

Before collecting pages, `holders` waits for all running peers’ `owc board --json` reports to agree on the peer IDs and offers. It passes those weights and site names to the same build’s `owc-ranking`, which names as many holders as the board calls for. The first archiver need not be the dispatcher. The report saves the weights and predicted holders. A capture must reach the predicted peers, not just any three. With fewer than three peers, all must have it. `join` sets the storage limits before startup so the board reflects the unequal offers. `change` predicts again from the enlarged board and records when the predicted holders have the captures. The `join` counters stop when all original peers know the newcomer’s fleet binding in every column. The additional `join_holders` counters cover the whole interval from startup of the newcomer to observing the predicted copies. A new peer need not displace any holder.

For remote questions the reader is neither a holder nor the crawl starter. It must have no WARC copy and the answer must report one of one peers answering. `down` stops the first predicted archiver in `holders`. For `cross` the two sites may rank different dispatchers or the same one. The crawl command must succeed and its final crawl counts must add up. A partial handoff fails the trial. Look in the command log for both output streams.

Add a row to `SCENARIOS` in [comparison.py](comparison.py) to combine a size, network, load, page count and optional question. The world already provides routers, process failure and restart. The comparison adds link shaping, unequal limits and enough non-overlapping addresses for 50 open peers.

### Reading the numbers

Each invocation prints its results directory under `target/test-world/_results/`. `summary.txt` gives median / worst over successful runs (lowest throughput, highest time or cost). Each column has a JSON file with individual results, machine load averages at the start and end of each run, the server request log, page lists, peer IDs, answers and failures. Each trial has its own command log. Five attempts, no replacement runs. A failed trial makes the command fail. A missing figure is not zero.

- Except for `cross`, the test server cycles through successful non-empty saved HTML responses up to 128 KiB, in batch order. A generated contents page links them on a single site. The report identifies the batch and response for each address and calculates the mean body bytes sent, including the contents page where used.
- Captures/s and requests/s use the same elapsed crawl command time. The server counts every request, including repeats. Each site has one host. Compare the busiest site as well as the total. `peak_site_requests_in_one_second` is the most requests one site received in any one-second window. `peak_site_overlap` is calculated separately: how many requests to one host overlapped, using server receive times and logged durations to the end of each response. A request ending as another arrives does not overlap. This does not count open connections or time in transit. The minimum gap is the shortest interval between successive arrivals at the same site, absent when no site got two requests. Both use server timestamps, not the fetchers’ clocks. The frontier paces a site across peers; ordinary placement paces each fetcher separately. No added throttle or change to the program’s site limits. A short burst can exceed a sustained rate. The report counts crawls reaching their requested capture limit. See the command log for refusals. The test deadline is 180 seconds for SQL and the greater of 180 seconds and four seconds per requested page for a crawl command. A separate trial deadline allows another seven minutes for other work but caps the entire trial at 45 minutes. On expiry the harness records a failure, removes the world and moves on.
- The comparison looks for the same response on three peers, with an eight-second sealing age. `warcio` reads response record IDs in open and sealed WARCs and replicas. The time from starting the crawl to first observing the same response on three peers is **not** a disk confirmation time. With the ranking all predicted holders must have it. The second time covers all requested visits; the rate divides visits by that time. Polling takes time and reads data on the peers.
- SQL time includes the command. Requester stats are differences in `owc status --json`, excluding lookups and transport. A worker is **not** a connection. Connection counts are unavailable. A live answer is checked against the number of requests seen, not certified fresh. Wrong answers, warnings about missing data and command errors are recorded separately.
- Interface counters include background traffic. The idle sample is five seconds after peers see neighbours, not a long-term average. Collection traffic covers all peers; question traffic covers the asker. Changes compare WARC locations on disk, not availability: stopping a peer leaves its files intact. The leave interval includes the question, the return interval ends on reconnection. These are observations at those points, not a wait for the network’s offline grace period.

## What is in a world

| Thing | Where |
|---|---|
| The fake internet | `30.77.0.0/24`. The real program counts these addresses as public |
| The home network | `192.168.1.0/24` |
| Carrier NAT network (`ROUTER=cgnat`) | `100.64.0.0/24`, between `router-1` and `carrier-1` |
| Every test name from the test server's `GET /hosts` | In each peer's hosts file, leading to the test server |
| `home-router.test` | In each peer's hosts file, leading to the peer's own router |
| A canary beside each peer | On that peer's own `127.0.0.1` and `[::1]`, TCP and UDP port 8082 |
| A canary on each router | On the router's inside address, TCP and UDP port 80 |

Router modes:

- **`closed`** drops all unsolicited inbound traffic and runs no UPnP service.
- **`upnp`** runs `miniupnpd` over nftables so a peer behind `router-1` can ask the router to forward a UDP port and remove it on shutdown.
- **`cgnat`** puts `router-1` (with UPnP enabled) behind `carrier-1` on `100.64.x.0/24`, so the home router's outside address is a carrier NAT address.
- **`upnp_blocked`** runs `miniupnpd` on `router-1` so local port mapping succeeds, while the router firewall still drops unsolicited inbound traffic on that mapped port.
- **`symmetric`** drops all unsolicited inbound traffic and maps outbound UDP to each open peer (`open-1`..`open-4`) and other home routers through disjoint outside port ranges so different destinations always see different outside ports (`hard` NAT).

Tests can also define multiple home routers (such as `World(peers=2, open_peers=2, routers=["closed", "symmetric"])`), placing each peer behind its own home network (`router-1`, `router-2`, ...).

Carrier NAT mode supports only one home router per world.

A canary is a listener that the program must never reach. Each one prints a line for every request, and `canary_requests()` reads them.

A second world gets the next ranges, `30.77.1.0/24` and `192.168.2.0/24`, because Docker refuses two networks on one range. `make world-status` shows the addresses of a world.

Outside `world-compare`, saved real responses are not served in a world, so the names under `replay.test` lead nowhere.

## Turning a session into a test

1. **Find it by hand** with the commands above.
2. **Write it down** as a test in `testworld/tests/`. Each test gets a fresh world:

```python
from testworld.world import World, WorldTest

class CrawlBehindARouter(WorldTest):
    world = World(peers=1)

    def test_a_peer_behind_a_home_router_crawls_a_site_it_finds_by_name(self):
        printed = self.world.owc("laptop-1", "crawl", "http://big.test/*", "--limit", "5")
        captured = self.world.captured(printed)
        self.assertEqual(len(captured), 5, printed)
        self.assertLessEqual(captured, self.world.expected("http://big.test/*"))
```

3. **Run it alone** with `make world-test TEST=crawl_behind_a_router`.
4. **From then on `make world-test` runs it,** on your machine and in CI.

What a test can use:

| On `self.world` | What it gives |
|---|---|
| `owc(peer, *arguments)` | Runs `owc` on that peer and returns everything it printed. The test fails if `owc` ends with an error |
| `start_peer(peer, *extra_args)` | Starts `owc peer run` with extra flags on a peer (when `World(..., auto_start=False)`) and waits until `owc status` answers. It refuses while `owc` still runs there, and remembers the flags once the peer is up, for `start_again` |
| `captured(printed)` | The addresses that `owc crawl` got an answer from, read from what it printed |
| `expected(pattern)` | The addresses a crawl of that pattern must capture, from the test server |
| `requests()` | The test server's request log, one entry per request |
| `events()` | Every line of every peer's logs, joined in time order, each with `on` set to the peer that wrote it |
| `hosts()` | The test server's `GET /hosts`: its names, and the private addresses it knows |
| `canary_requests()` | The requests each canary logged, by peer and router |
| `fetch_without_owc(peer, address)` | Fetches an address from that peer with no rules at all, to show that a canary can be reached |
| `send_udp_without_owc(peer, address, port)` | Sends a raw UDP packet from that peer with no rules at all, to show that a UDP canary can be reached |
| `router_mappings()` | Lists active UPnP DNAT rules on `router-1` |
| `change_router_outside_ip(new_host_octet)` | Moves `router-1`'s outside IPv4 address to simulate an ISP address change. Port mappings made with UPnP before it still use the old address until `reboot_router(keep_upnp=True)` |
| `reboot_router(keep_upnp=False)` | Flushes UPnP DNAT rules and conntrack entries on `router-1`, either disabling UPnP and blocking inbound (`keep_upnp=False`) or restarting `miniupnpd` with an empty lease table (`keep_upnp=True`) |
| `block_inbound(peer)` | Installs a drop-unsolicited-inbound firewall on a peer so it acts as a closed peer without router hairpinning |
| `kill_peer(peer)` | Kills every `owc` process on that peer at once, and waits until they are gone. See below |
| `start_again(peer)` | Starts `owc peer run` on that peer again, with the flags it was last started with, and waits until `owc status` answers. It works after `kill_peer` and after `owc peer stop`, and refuses while `owc` still runs there |
| `cut(side, other_side=None, without_server=())` | Cuts the network between two lists of peers. `other_side` is every other peer when it is not given. The peers in `without_server` lose the test server too. A new cut replaces the one before. See below |
| `mend()` | Takes the cut away, so every peer reaches every other again |
| `peer_address(peer)`, `router_address`, `router_outside`, `server_address` | The addresses of this world |

What keeps a world test giving the same answer every time:

- **A fresh world for every test,** with address ranges of its own.
- **Readiness is checked.** Containers must report ready, and started peers must answer `owc status`. Tests wait for the state they need within a deadline.
- **The test server's pages come from a seed,** and it knows what a crawl must capture. For a crawl with a limit it cannot say which pages, so such a test checks the count, and that every captured address is on the list.

Choose a world test when the mistake needs the shipped program, real name lookup, routing or process failure to reproduce. See [`tests/`](tests/) for current cases and [Contributing](../CONTRIBUTING.md#code) for the test rules.

## Breaking things

**Killing a peer kills its `owc` processes, not its container.** `kill_peer` sends `SIGKILL` to every `owc` process on the peer, so `owc peer run` gets no chance to stop: no `peer stopped` line in its logs, and a control socket left behind. The container stays, with the peer's data folder, its keys, its route to its router and its hosts file, so `start_again` brings back the same peer. Killing the container instead would lose the route and the hosts file, which the world sets when it starts, and would have to set them again. One difference from a machine that loses power: the peer's kernel is still there, so it may answer a packet for the dead peer with an ICMP "port unreachable".

**A cut marks each packet with its side.** On every peer of a cut, a table of nftables rules (`owc_cut`) sets the DSCP field of each packet it sends to its side's mark, and drops each packet that arrives with the other side's mark. Routers and Docker's networks pass the field on untouched, so the cut holds however the packet travelled: on one home network, through a home router of any mode and its port mappings, through the carrier NAT, or between open peers. It drops packets, not new connections only, so a connection that was open stops carrying anything at once, and the program finds out the way it would on a real network. The test server sends no mark, so both sides still reach it, unless a peer is in `without_server`, which drops its packets to and from the test server too. A peer on neither side sends no mark and still reaches both sides. For a network truly split in two, put every peer on a side, which is what leaving `other_side` out does. The rules are set on one peer after another, so for a moment during `cut` some peers are cut and others are not: a test waits for what it expects after `cut` returns and does not count from the moment it was called. The rules are set from a helper container with `NET_ADMIN`, as the route is, so a peer itself has no extra rights. `mend` removes the table on every peer.

## When a test fails

- **What its world printed is kept** in `target/test-world/_failed/<the test's full name>/`: what `owc` printed on each peer, the test server's request log, every peer's logs joined in `events.jsonl`, and what each container printed. CI keeps that folder with the run. A world that fails to start leaves the same files in `target/test-world/<name>/`, and is taken down.
- **With `KEEP=1` the world itself stays up.** The test prints the commands to look around in it, such as `make world-status WORLD=refuses-private-addresses`. Take it down when you are done. It is replaced when that test runs again.

A world's name is its test class's name, in small letters with hyphens.

## How it is built

| File | What is in it |
|---|---|
| `world.py` | A world: its Compose file, its addresses, and every action. `WorldTest` is what a test builds on |
| `__main__.py` | The `make` commands |
| `image/` | The one image every container uses, with the router's rules and the canary |
| `tests/` | The world tests |

- **A world is one Docker Compose file,** written to `target/test-world/<name>/compose.yaml`. It is written as JSON, which Compose reads as it reads YAML, so Python needs no extra library.
- **Both networks are Docker macvlan networks in closed mode.** Docker's ordinary closed network drops a router's traffic, and lets a container reach your machine.
- **A peer has no extra rights.** A helper container sets the peer's route to its router when the world starts.
- **Docker's own names do not reach a peer behind a router,** so the names are lines in the peer's hosts file.
- **`owc` is the build from your working tree.** Every `make world-up` and `make world-test` builds it again first, which takes under a second when nothing changed.

With `BUILD=container`, the build cache persists in the Docker volumes `owc-world-target` and `owc-world-cargo`.

## Limits

The world has IPv4 home routers only. It does not simulate sleeping machines or deleted data folders. Outside `world-compare`, saved responses are disabled with `--no-replay`; use the [standalone test server](../testserver/README.md#replaytest) for them.
