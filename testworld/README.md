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
- **`laptop-1`** is a peer. It holds `owc` as built from your working tree, runs `owc peer run` as soon as the world is up, and reaches the fake internet only through its router.

Nothing in a world can reach the real internet or your machine.

## What you need

- Docker with Compose, running, and permission to use it.
- Python 3.9 or newer, with nothing to install.
- On Linux, Rust, because `owc` is built on your machine. On a Mac it is built in a container, so Rust is not needed.

`make world-up` checks for these and says what is missing.

## Commands

```sh
make world-up                                 # start a fresh world in the background
make world-status                             # the test server, the router and the peers
make world-owc ARGS="crawl 'http://big.test/*' --limit 5"
make world-logs                               # what owc printed on each peer
make world-requests                           # what the test server saw
make world-diaries                            # every peer's diary, joined in time order
make world-kill PEER=laptop-1                 # owc on that peer dies at once, as if the power went
make world-start PEER=laptop-1                # start it again, as it was started before
make world-cut SIDE=laptop-1,open-1           # cut those peers off from every other peer
make world-mend                               # take every cut away
make world-down
make world-test                               # every world test, each in a world of its own
make world-test TEST=crawl_behind_a_router KEEP=1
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

- **Every command prints what it ran underneath,** each line starting with `$`. `world-owc` and `world-requests` also print the line a test would use for the same thing.
- **Test names work as written,** such as `http://big.test/`. They need `http://` in front, because a pattern without a scheme means `https` and the test server speaks only `http`.
- **Crawls are slow on purpose.** The real program fetches one page a second from a site (decision 32), so 20 pages take 20 seconds.
- **`make world-up` always starts fresh.** A world of the same name is taken down first, and its peers' stores go with it.
- **`world-kill`, `world-start`, `world-cut` and `world-mend` print the line a test would use** for the same thing.
- **The first `make world-up` is slow.** It builds an image for the containers, which takes a minute or two, and on a Mac it builds `owc`, which takes a few minutes. After that a world is up in a few seconds.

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

A world can also define multiple home routers (such as `World(peers=2, open_peers=2, routers=["closed", "symmetric"])`), placing each peer behind its own home network (`router-1`, `router-2`, ...).

A canary is a listener that the program must never reach. Each one prints a line for every visit, and `canary_visits()` reads them.

A second world gets the next ranges, `30.77.1.0/24` and `192.168.2.0/24`, because Docker refuses two networks on one range. `make world-status` shows the addresses of a world.

Saved real responses are not served in a world, so the names under `replay.test` lead nowhere.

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
| `create_network(peer, network="owc-main", shift_secs=None)` | Creates a new network on `peer` (`owc network create --no-start`, with `--shift-secs` when given) and returns its `network_id` |
| `join_network(peer, seed_addr, network_id, note=None, network="owc-main")` | Runs `owc peer join --no-start` on `peer` and returns its `member_id` |
| `join_and_approve(admin_peer, join_peer, seed_addr, network_id, *start_args, ...)` | Joins `join_peer`, approves it on `admin_peer`, starts `join_peer`, and waits until it holds its membership pass |
| `captured(printed)` | The addresses that `owc crawl` got an answer from, read from what it printed |
| `expected(pattern)` | The addresses a crawl of that pattern must capture, from the test server |
| `requests()` | The test server's request log, one entry per request |
| `diaries()` | Every line of every peer's [diary](../docs/architecture/peers.md), joined in time order, each with `on` set to the peer that wrote it |
| `hosts()` | The test server's `GET /hosts`: its names, and the private addresses it knows |
| `canary_visits()` | The visits each canary logged, by peer and router |
| `fetch_without_owc(peer, address)` | Fetches an address from that peer with no rules at all, to show that a canary can be reached |
| `send_udp_without_owc(peer, address, port)` | Sends a raw UDP packet from that peer with no rules at all, to show that a UDP canary can be reached |
| `router_mappings()` | Lists active UPnP DNAT rules on `router-1` |
| `find_lines(peer, via, target)`, `send_message(...)`, `send_direct(...)`, `callback(...)`, `punch(...)`, `try_punch(...)`, `take_messages(peer)` | Drives open-line lookup (returning `reach` and `holders`), small messages, direct call-backs, simultaneous dials and inbox reads over the peer's local control socket (`control_client.py`) |
| `reach(peer, target)` | Has `peer` reach `target` by its peer id, the way its announcement says: at an address if it is open, or through one of the open peers that hold its lines. It fails if that cannot be done |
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
- **Nothing waits a fixed time.** A world counts as up when every container says it is ready.
- **The test server's pages come from a seed,** and it knows what a crawl must capture. For a crawl with a limit it cannot say which pages, so such a test checks the count, and that every captured address is on the list.

Every test must be able to catch a mistake that no faster test catches. The tests here:

- **`test_diaries.py`** catches a diary that cannot be used to follow a crawl: two peers each crawl a site, and the collected diaries must hold every fetch of each crawl, in the order the test server saw them, with the crawl's id, on the peer that made them.
- **`test_crawl_behind_a_router.py`** catches a program whose own name lookup or own connection only works with the stand-ins the Rust tests hand it.
- **`test_refuses_private_addresses.py`** catches a program that reaches its own machine or its own router. It first shows that every canary can be reached, so it cannot pass because a canary was down.
- **`test_open_peer.py`** exercises the shipped `owc` peer against real routers: opening a UPnP port, verifying reachability, accepting a second inbound peer, and removing the mapping on `owc peer stop`; catching CGNAT early with the carrier NAT status and hint; catching a working UPnP mapping whose inbound traffic is blocked; and refusing private UDP seed addresses with zero UDP canary hits.
- **`test_open_lines.py`** exercises open lines with the shipped `owc` peer over its local control socket: keeping two open lines behind CGNAT, announcing them to other peers, and replacing a stopped open peer while the other line stays up; delivering a small message, and a direct call-back asked for by an open peer that has no connection to the peer behind the router, which survives stopping the open-line peer; and recovering an open line under the same peer id after the router's outside address changes, settling on `easy` with two open lines again, and a direct call-back from an open peer with no connection to it.
- **`test_reachability.py`** exercises two-observer NAT classification and silent router reboot recovery with the shipped `owc` peer: classifying and announcing `easy` behind a `closed` router and `hard` behind a `symmetric` router; withdrawing `open`, failing over a child peer, and falling back to `easy` with two open lines after `reboot_router(keep_upnp=False)`; and withdrawing stale `open`, holding temporary lines, remapping UPnP, recovering `open`, and unmapping cleanly on `owc peer stop` after `reboot_router(keep_upnp=True)`.
- **`test_simultaneous_dial.py`** exercises simultaneous dial between two closed peers behind separate home routers: two easy routers punch through both firewalls and keep talking directly after the open-line peer stops, while an easy peer attempting a simultaneous dial against a peer behind a `symmetric` router receives a structured `direct_failed` error promptly.
- **`test_kill_and_start_again.py`** catches a kill that is really a clean stop, a start again that loses the peer's keys or the flags it was started with, and one that does not work after a clean stop: the peer that other peers know by its fixed address is killed, the other peer must see it gone, its last diary line must not be `peer_stopped`, and once started again it must have the same peer id and be connected again, also after a clean stop.
- **`test_cut.py`** catches a cut that misses packets that pass through a home router, that leaves open connections carrying, that cuts a side from itself or from the test server, a `without_server` that does nothing, and a mend that leaves rules behind: with an open peer and a peer behind a home router on each side, each laptop keeps only its line to the open peer on its own side, the open peers lose each other, a message across the cut fails, every peer still fetches from the test server, and after mending each laptop holds lines with both open peers again.
- **`test_neighbours.py`** catches announcements and neighbours that do not hold up when things break: after a cut is mended, every peer of both sides must hold the same announcements again, including one signed on one side during the cut, and open peers of the two sides must be neighbours again, within 60 seconds; a peer killed while another signed a new announcement must hold it soon after it starts again; and a peer whose router gets a new outside address, and restarts its UPnP service as a home router does when it reconnects, must sign a new announcement that reaches another peer within 30 seconds, which then reaches it by its peer id.
- **`test_reliable_peers.py`** catches a list of reliable peers that does not grow, does not agree, or changes on the wrong side of a cut, with a shift of a minute: a network started from one open peer, joined by seven more open peers and three behind a home router, must come to one list on every peer with all eleven ranked and three reliable, and the same three librarians for the first shelf; cut so that one of the three reliable peers and one other peer are on the smaller side, the larger side must work out a list without the smaller side's peers, while the smaller side keeps the very list it had; and after mending, every peer must hold one list again.
- **`test_membership.py`** exercises creating a network, joining with a note across a closed router, pending refusal before approval, admin approval and member id display, network record edits and on-demand show, foreign-network rejection, admin/owner role transitions and last-owner step-down refusal, and live member removal with eviction and self-removal.

## Breaking things

**Killing a peer kills its `owc` processes, not its container.** `kill_peer` sends `SIGKILL` to every `owc` process on the peer, so `owc peer run` gets no chance to stop: no `peer_stopped` line in its diary, no goodbye to the peers it was connected to, no port mapping removed, and a control socket left behind. They notice only when nothing more comes from it. The container stays, with the peer's data folder, its keys, its route to its router and its hosts file, so `start_again` brings back the same peer. Killing the container instead would lose the route and the hosts file, which the world sets when it starts, and would have to set them again. One difference from a machine that loses power: the peer's kernel is still there, so it may answer a packet for the dead peer with an ICMP "port unreachable".

**A cut marks each packet with its side.** On every peer of a cut, a table of nftables rules (`owc_cut`) sets the DSCP field of each packet it sends to its side's mark, and drops each packet that arrives with the other side's mark. Routers and Docker's networks pass the field on untouched, so the cut holds however the packet travelled: on one home network, through a home router of any mode and its port mappings, through the carrier NAT, or between open peers. It drops packets, not new connections only, so a connection that was open stops carrying anything at once, and the program finds out the way it would on a real network. The test server sends no mark, so both sides still reach it, unless a peer is in `without_server`, which drops its packets to and from the test server too. A peer on neither side sends no mark and still reaches both sides. So it can also pass things between them: an open peer on neither side that holds a line for a peer of one side still forwards a small message to it from the other. For a network truly split in two, put every peer on a side, which is what leaving `other_side` out does. The rules are set on one peer after another, so for a moment during `cut` some peers are cut and others are not: a test waits for what it expects after `cut` returns and does not count from the moment it was called. The rules are set from a helper container with `NET_ADMIN`, as the route is, so a peer itself has no extra rights. `mend` removes the table on every peer.

Program behaviour seen with these, not a fault of the world: an open peer that loses a neighbour across a cut tries to pick another from the announcements it holds, including those of the other side; each peer across the cut that it could not reach rests for 30 seconds, then longer with each failure. So once a short cut is mended, the two sides become neighbours again when those rests end, within the 60 seconds the test allows.

## When a test fails

- **What its world printed is kept** in `target/test-world/_failed/<the test's full name>/`: what `owc` printed on each peer, the test server's request log, every peer's diary joined in `diaries.jsonl`, and what each container printed. CI keeps that folder with the run. A world that fails to start leaves the same files in `target/test-world/<name>/`, and is taken down.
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

On a Mac, and anywhere with `BUILD=container`, the build is kept between runs in two Docker volumes. To remove them: `docker volume rm owc-world-target owc-world-cargo`.

## Not here yet

- Other ways to break things: a peer that sleeps, a slow link, a peer whose data folder is deleted. Each comes with the networking part it tests.
- IPv6 home routers.
- Saved real responses, and names under `replay.test`.
