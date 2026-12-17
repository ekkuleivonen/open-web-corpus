import json
import time

from testworld.world import World, WorldTest, run


class BoardWorld(World):
    def compose(self, target):
        settings = super().compose(target)
        self.clock = self.folder / "clock"
        self.clock.mkdir()
        self.offset = 0
        self.advance(0)
        for peer in self.peers:
            service = settings["services"][peer]
            service["volumes"].append(f"{self.clock}:/clock:ro")
            service["environment"] = {
                "LD_PRELOAD": "/opt/clock.so",
                "FAKETIME_TIMESTAMP_FILE": "/clock/offset",
                "FAKETIME_DONT_FAKE_MONOTONIC": "1",
                "FAKETIME_NO_CACHE": "1",
            }
        return settings

    def advance(self, seconds):
        self.offset += seconds
        pending = self.clock / "next-offset"
        pending.write_text(f"+{self.offset}\n")
        pending.replace(self.clock / "offset")


class PeerBoard(WorldTest):
    world = BoardWorld(peers=1, open_peers=9, auto_start=False)

    def agree(self, peers, expected):
        deadline = time.monotonic() + 120
        while True:
            views = [json.loads(self.world.owc(peer, "board", "--json")) for peer in peers]
            board = views[0]["board"]
            offers = {row["peerId"]: row["storageOffered"] for row in board}
            if (offers == expected and len(board) == len(expected)
                    and all(view["board"] == board and view["caughtUpWithNeighbour"] == (len(peers) > 1) for view in views)):
                return board
            self.assertLess(time.monotonic(), deadline, views)
            self.world.advance(10)
            time.sleep(2)

    def test_peers_agree_after_joining_changing_an_offer_and_stopping(self):
        world = self.world
        peers = world.open_peers + world.home_peers
        expected = {}
        stay_up = 86400
        for i, peer in enumerate(peers, 1):
            offer = i * 1000000
            if i == 1:
                world.owc(peer, "network", "create", "--yes", "--no-start", "--disk-bytes", str(offer),
                          "--report-stay-up-seconds", str(stay_up))
            else:
                ticket = world.owc(peers[0], "network", "invite").strip()
                world.join(peer, ticket, "--no-start", "--disk-bytes", str(offer))
            world.owc(peer, "peer", "start")
            identity = json.loads(world.owc(peer, "status", "--json"))["peer"]["peerId"]
            expected[identity] = offer
            if i not in (1, 4, 10):
                continue
            board = self.agree(peers[:i], expected)
            self.assertTrue(all(row["postedAtSeconds"] > 0 and row["softwareVersion"] and row["bytesStored"] >= 0 for row in board))
            self.assertIn(identity, world.owc(peer, "board"))
            expected[identity] += 123
            run("docker", "exec", "-i", world.container(peer), "tee", "/root/.local/share/owc/peer/contribution.json",
                input=json.dumps({"disk_bytes": expected[identity]}))
            self.agree(peers[:i], expected)
            if i == 1:
                continue
            world.kill_peer(peer)
            world.advance(stay_up // 2)
            for survivor in peers[:i - 1]:
                rows = json.loads(world.owc(survivor, "board", "--json"))["board"]
                self.assertIn(identity, {row["peerId"] for row in rows})
            world.advance(stay_up // 2)
            del expected[identity]
            self.agree(peers[:i - 1], expected)
            if i == 4:
                world.owc(peer, "peer", "start")
                expected[identity] = offer + 123
