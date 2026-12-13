import json
import time

from testworld.world import World, WorldTest, run


class CrawlBehindARouter(WorldTest):
    world = World(peers=1)

    def test_a_peer_behind_a_home_router_crawls_a_site_it_finds_by_name(self):
        peer = json.loads(self.world.owc("laptop-1", "status", "--json"))["peer"]
        self.assertEqual(peer["neighbourCount"], 0)
        self.assertEqual(len(peer["offer"]["offered_roles"]), 5)
        self.assertIsNone(peer["offer"]["ip_country"])
        printed = self.world.owc("laptop-1", "crawl", "http://big.test/*", "--limit", "5")
        captured = self.world.captured(printed)
        self.assertEqual(len(captured), 5, printed)
        self.assertLessEqual(captured, self.world.expected("http://big.test/*"))
        seen_from = {request["client"].rsplit(":", 1)[0] for request in self.world.requests()}
        self.assertEqual(seen_from, {self.world.router_outside})
        answer = self.world.owc("laptop-1", "sql", "SELECT count(*) AS n FROM captures")
        self.assertEqual(answer.splitlines()[1].strip(), "5")


class InviteBehindARouter(WorldTest):
    world = World(peers=1, open_peers=1, auto_start=False)

    def test_a_home_peer_joins_an_open_peer_without_an_internet_relay(self):
        self.world.owc("open-1", "network", "create")
        ticket = run("docker", "exec", self.world.container("open-1"), "owc", "network", "invite")
        run("docker", "exec", "--interactive", self.world.container("laptop-1"), "sh", "-c",
            'read -r ticket && exec owc network join "$ticket"', input=ticket)
        deadline = time.monotonic() + 30
        while True:
            a, b = [json.loads(self.world.owc(peer, "status", "--json"))["peer"] for peer in self.world.peers]
            self.assertEqual(a["networkId"], b["networkId"])
            self.assertNotEqual(a["peerId"], b["peerId"])
            if a["neighbours"].get(b["peerId"]) and b["neighbours"].get(a["peerId"]):
                break
            if time.monotonic() > deadline:
                self.fail(f"Offers did not arrive: {a} {b}")
            time.sleep(0.1)
