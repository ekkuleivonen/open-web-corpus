import re
import time

from testworld.world import World, WorldTest


class Diaries(WorldTest):
    world = World(peers=2)

    def test_the_collected_diaries_follow_each_crawl_fetch_by_fetch(self):
        crawls = {}
        for peer, host in [("laptop-1", "big.test"), ("laptop-2", "news.small.co.uk")]:
            printed = self.world.owc(peer, "crawl", f"http://{host}/*", "--limit", "4")
            crawls[re.search(r"^crawl (\S+) of ", printed, re.M).group(1)] = (peer, host)
        asked = self.world.requests()
        expected = {
            crawl: [f"http://{request['host']}{request['target']}" for request in asked if request["host"] == host]
            for crawl, (peer, host) in crawls.items()
        }
        deadline = time.monotonic() + 5
        while True:
            diaries = self.world.diaries()
            fetches = {
                crawl: [line for line in diaries if line["what"] == "fetch" and line.get("crawl") == crawl]
                for crawl in crawls
            }
            if all(len(fetches[crawl]) >= len(expected[crawl]) for crawl in crawls) or time.monotonic() > deadline:
                break
            time.sleep(0.2)
        for crawl, (peer, host) in crawls.items():
            self.assertEqual({line["on"] for line in fetches[crawl]}, {peer}, diaries)
            self.assertEqual([line["address"] for line in fetches[crawl]], expected[crawl])
