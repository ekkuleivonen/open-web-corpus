import re

from testworld.world import World, WorldTest


class Diaries(WorldTest):
    world = World(peers=2)

    def test_the_collected_diaries_follow_each_crawl_request_by_request(self):
        crawls = {}
        for peer, host in [("laptop-1", "big.test"), ("laptop-2", "news.small.co.uk")]:
            printed = self.world.owc(peer, "crawl", f"http://{host}/*", "--limit", "4")
            crawls[re.search(r"^crawl (\S+) of ", printed, re.M).group(1)] = (peer, host)
        diaries = self.world.diaries()
        asked = self.world.requests()
        for crawl, (peer, host) in crawls.items():
            requests = [line for line in diaries if line["what"] == "request" and line.get("crawl") == crawl]
            self.assertEqual({line["on"] for line in requests}, {peer}, diaries)
            self.assertEqual(
                [line["address"] for line in requests],
                [f"http://{request['host']}{request['target']}" for request in asked if request["host"] == host],
            )
