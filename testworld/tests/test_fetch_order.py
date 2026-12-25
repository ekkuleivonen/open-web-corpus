import json
import time
from collections import Counter

from testworld.world import World, WorldTest


class FetchOrder(WorldTest):
    world = World(peers=0, open_peers=2, auto_start=False)

    def start(self, peer, **settings):
        self.world.test_settings = settings
        self.world.owc(peer, "peer", "start")

    def crawl(self, peer, pages, pattern="http://big.test/*"):
        before = len(self.world.requests())
        printed = self.world.owc(peer, "crawl", pattern, "--limit", str(pages))
        self.assertEqual(len(self.world.captured(printed)), pages, printed)
        clients = [request["client"].rsplit(":", 1)[0] for request in self.world.requests()[before:]]
        names = {self.world.peer_address(name): name for name in self.world.peers}
        return Counter(names[client] for client in clients)

    def limit(self, peer, **limits):
        path = "/root/.local/share/owc/peer/contribution.json"
        self.world.replace_file(peer, path, json.dumps({"disk_bytes": 10 << 30, **limits}))

    def wait_for(self, asker, peer, key, value):
        deadline = time.monotonic() + 60
        while True:
            rows = json.loads(self.world.owc(asker, "board", "--json"))["board"]
            if any(row["peerId"] == peer and row[key] == value for row in rows):
                return rows
            self.assertLess(time.monotonic(), deadline, rows)
            time.sleep(0.2)

    def test_a_data_centre_peer_fetches_only_what_the_other_cannot(self):
        world = self.world
        home, data_centre = world.peers
        world.owc(home, "network", "create", "--yes", "--no-start")
        self.start(home)
        world.join(data_centre, world.owc(home, "network", "invite").strip(), "--no-start")
        self.start(data_centre, data_centre=True)
        ids = {p: json.loads(world.owc(p, "status", "--json"))["peer"]["peerId"] for p in world.peers}
        for peer in world.peers:
            rows = self.wait_for(peer, ids[data_centre], "dataCentre", True)
            self.assertEqual([row["peerId"] for row in rows if row["dataCentre"] is None], [ids[home]])
        self.assertIn("# known to be in a data centre", world.owc(home, "board"))
        board = self.board(world.peers)
        found = sorted(world.expected("http://big.test/about/*"))[:200]
        draw = self.ranking(home, [{**row, "dataCentre": None} for row in board], found, "fetch")
        pages = [page for page in found if draw[page][0] == ids[data_centre]][:8]
        self.assertEqual(len(pages), 8)
        order = self.ranking(home, board, pages, "fetch")
        self.assertEqual({tuple(peers) for peers in order.values()}, {(ids[home], ids[data_centre])})
        for page in pages:
            self.assertEqual(self.crawl(data_centre, 1, page), {home: 1}, page)

        self.limit(home, cpu_millicores=1000)
        self.wait_for(data_centre, ids[home], "cpuMillicores", 1000)
        split = self.crawl(data_centre, 60)
        self.assertGreater(split[home], 0)
        self.assertGreater(split[data_centre], 0)

        world.kill_peer(home)
        self.assertEqual(self.crawl(data_centre, 2), {data_centre: 2})

        self.start(home)
        self.limit(home, memory_bytes=1 << 28)
        self.wait_for(data_centre, ids[home], "notReady", ["Fetch"])
        self.assertEqual(self.crawl(data_centre, 5), {data_centre: 5})
