import time

from testworld.world import World, WorldTest


class Events(WorldTest):
    world = World(peers=2)

    def test_the_collected_logs_match_each_peers_requests(self):
        hosts = {"laptop-1": "big.test", "laptop-2": "news.small.co.uk"}
        for peer, host in hosts.items():
            self.world.owc(peer, "crawl", f"http://{host}/*", "--limit", "4")
        asked = self.world.requests()
        deadline = time.monotonic() + 5
        while True:
            fetches = [line for line in self.world.events() if line.get("message") == "fetch"]
            if len(fetches) >= len(asked) or time.monotonic() > deadline:
                break
            time.sleep(0.2)
        for peer, host in hosts.items():
            expected = [f"http://{host}{r['target']}" for r in asked if r["host"] == host]
            self.assertTrue(expected)
            self.assertCountEqual([line["address"] for line in fetches if line["on"] == peer], expected)
