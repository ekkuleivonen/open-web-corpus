from testworld.world import World, WorldTest


class CrawlBehindARouter(WorldTest):
    world = World(peers=1)

    def test_a_peer_behind_a_home_router_crawls_a_site_it_finds_by_name(self):
        printed = self.world.owc("laptop-1", "crawl", "http://big.test/*", "--limit", "5")
        captured = self.world.captured(printed)
        self.assertEqual(len(captured), 5, printed)
        self.assertLessEqual(captured, self.world.expected("http://big.test/*"))
        seen_from = {request["client"].rsplit(":", 1)[0] for request in self.world.requests()}
        self.assertEqual(seen_from, {self.world.router_outside})
