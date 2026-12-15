import json
import time

from testworld.world import World, WorldTest, run


class CrawlBehindARouter(WorldTest):
    world = World(peers=1)

    def test_a_peer_behind_a_home_router_crawls_a_site_it_finds_by_name(self):
        peer = json.loads(self.world.owc("laptop-1", "status", "--json"))["peer"]
        self.assertEqual(peer["neighbourCount"], 0)
        self.assertEqual(len(peer["contribution"]["roles"]), 5)
        self.assertIsNone(peer["contribution"]["ip_country"])
        printed = self.world.owc("laptop-1", "crawl", "http://big.test/*", "--limit", "5")
        captured = self.world.captured(printed)
        self.assertEqual(len(captured), 5, printed)
        self.assertLessEqual(captured, self.world.expected("http://big.test/*"))
        seen_from = {request["client"].rsplit(":", 1)[0] for request in self.world.requests()}
        self.assertEqual(seen_from, {self.world.router_outside})
        self.wait_for_count("laptop-1", "SELECT count(*) AS n FROM captures", 5)


class InviteBehindARouter(WorldTest):
    world = World(peers=1, open_peers=1, auto_start=False)

    def test_a_home_peer_joins_an_open_peer_without_an_internet_relay(self):
        self.world.owc("open-1", "network", "create")
        ticket = self.world.owc("open-1", "network", "invite").strip()
        self.world.owc("laptop-1", "network", "join", ticket)
        for peer in self.world.peers:
            self.assertFalse(ticket in self.world.logs(peer), "invitation leaked into a peer log")
        before = self.wait_for_contributions(30)
        self.world.owc("open-1", "peer", "stop")
        self.world.owc("open-1", "peer", "start")
        self.assertEqual(self.wait_for_contributions(85), before)

    def test_one_crawl_fetches_pages_from_both_sides_of_the_router(self):
        self.world.owc("open-1", "network", "create")
        ticket = self.world.owc("open-1", "network", "invite").strip()
        self.world.owc("laptop-1", "network", "join", ticket)
        self.wait_for_contributions(30)
        printed = self.world.owc("laptop-1", "crawl", "http://big.test/*", "--limit", "5")
        captured = self.world.captured(printed)
        self.assertEqual(len(captured), 5, printed)
        self.assertLessEqual(captured, self.world.expected("http://big.test/*"))
        requests = self.world.requests()
        self.assertEqual(len(requests), 5)
        self.assertEqual({request["client"].rsplit(":", 1)[0] for request in requests},
                         {self.world.router_outside, self.world.peer_address("open-1")})

    def wait_for_contributions(self, timeout):
        deadline = time.monotonic() + timeout
        while True:
            a, b = [json.loads(self.world.owc(peer, "status", "--json"))["peer"] for peer in self.world.peers]
            self.assertEqual(a["networkId"], b["networkId"])
            self.assertNotEqual(a["peerId"], b["peerId"])
            if a["neighbours"].get(b["peerId"]) and b["neighbours"].get(a["peerId"]):
                self.assertEqual(a["neighbourCount"], 1)
                self.assertEqual(b["neighbourCount"], 1)
                return a["networkId"], a["peerId"], b["peerId"]
            if time.monotonic() > deadline:
                self.fail(f"Contributions did not arrive: {a} {b}")
            time.sleep(0.5)


class RecommendedFetcher(WorldTest):
    world = World(peers=0, open_peers=7, auto_start=False)

    def test_a_non_fetching_neighbour_introduces_the_only_fetcher(self):
        world = self.world
        bob = "open-1"
        world.owc(bob, "network", "create")
        ticket = world.owc(bob, "network", "invite").strip()
        for peer in world.peers[1:]:
            world.owc(peer, "network", "join", ticket, "--no-start")
            run("docker", "exec", "-i", world.container(peer), "tee", "/root/.local/share/owc/peer/contribution.json",
                input='{"roles":["storage:archive","storage:index"]}')
            world.owc(peer, "peer", "start")

        def status(peer):
            return json.loads(world.owc(peer, "status", "--json"))["peer"]

        fetcher = status(bob)["peerId"]
        deadline = time.monotonic() + 40
        while True:
            peers = {p: status(p) for p in world.peers[1:]}
            middle = {s["peerId"] for s in peers.values() if s["neighbours"].get(fetcher)}
            alice = next((p for p, s in peers.items() if fetcher not in s["neighbours"]
                          and middle.intersection(s["neighbours"]) and all(s["neighbours"].values())), None)
            if alice:
                break
            self.assertLess(time.monotonic(), deadline, "No two-hop route to the fetcher")
            time.sleep(0.5)
        self.assertFalse(any("compute:crawl" in o["roles"] for o in peers[alice]["neighbours"].values()))
        printed = world.owc(alice, "crawl", "http://feeds.test/*", "--limit", "100")
        self.assertEqual(len(world.captured(printed)), 13, printed)
        self.assertNotIn(fetcher, status(alice)["neighbours"])
        requests = world.requests()
        self.assertEqual(len(requests), 13)
        remote = {f"http://feeds.test{r['target']}" for r in requests if r["client"].split(":")[0] == world.peer_address(bob)}
        self.assertGreater(len(remote), 1, requests)
        world.owc(alice, "peer", "stop")
        report = json.loads(world.owc(bob, "doctor", "--json"))
        self.assertEqual((report["captures"], report["problems"]), (len(remote), []))
        world.owc(bob, "peer", "stop")
        confirmed = {line["address"] for line in world.events_on(alice) if line["what"] == "archive"
                     and line["fetcher"] == fetcher and line["outcome"] == "confirmed"}
        self.assertEqual(confirmed, remote)
