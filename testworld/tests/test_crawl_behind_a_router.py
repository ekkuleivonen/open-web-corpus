import json
import time

from testworld.world import World, WorldTest


class CrawlBehindARouter(WorldTest):
    world = World(peers=1)

    def test_a_peer_behind_a_home_router_crawls_a_site_it_finds_by_name(self):
        peer = json.loads(self.world.owc("laptop-1", "status", "--json"))["peer"]
        self.assertEqual(peer["neighbourCount"], 0)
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
        self.world.owc("open-1", "network", "create", "--yes")
        ticket = self.world.owc("open-1", "network", "invite").strip()
        self.world.join("laptop-1", ticket)
        for peer in self.world.peers:
            self.assertFalse(ticket in self.world.logs(peer), "invitation leaked into a peer log")
        before = self.wait_for_contributions(30)
        self.world.owc("open-1", "peer", "stop")
        self.world.owc("open-1", "peer", "start")
        self.assertEqual(self.wait_for_contributions(85), before)

    def test_the_dispatcher_lends_addresses_across_the_home_router(self):
        self.world.owc("open-1", "network", "create", "--yes")
        ticket = self.world.owc("open-1", "network", "invite").strip()
        self.world.join("laptop-1", ticket)
        _, laptop, open_peer = self.wait_for_contributions(30)
        board = self.board(self.world.peers)
        dispatcher, borrower = self.ranking("laptop-1", board, ["big.test"], "dispatch")["big.test"]
        addresses = {laptop: self.world.router_outside, open_peer: self.world.peer_address("open-1")}
        printed = self.world.owc("laptop-1", "crawl", "http://big.test/*", "--limit", "5")
        captured = self.world.captured(printed)
        self.assertEqual(len(captured), 5, printed)
        self.assertLessEqual(captured, self.world.expected("http://big.test/*"))
        requests = self.world.requests()
        self.assertEqual(len(requests), 5)
        seen_from = {request["client"].rsplit(":", 1)[0] for request in requests}
        start = "http://big.test/"
        fetcher = self.ranking("laptop-1", board, [start], "fetch")[start][0]
        self.assertEqual(addresses[fetcher], requests[0]["client"].rsplit(":", 1)[0])
        self.assertLessEqual(seen_from, {addresses[dispatcher], addresses[borrower]})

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
