from concurrent.futures import ThreadPoolExecutor
import json
import os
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
            service["environment"].update({
                "LD_PRELOAD": "/opt/clock.so",
                "FAKETIME_TIMESTAMP_FILE": "/clock/offset",
                "FAKETIME_DONT_FAKE_MONOTONIC": "1",
                "FAKETIME_NO_CACHE": "1",
            })
        return settings

    def advance(self, seconds):
        self.offset += seconds
        pending = self.clock / "next-offset"
        pending.write_text(f"+{self.offset}\n")
        pending.replace(self.clock / "offset")


class PeerBoard(WorldTest):
    world = BoardWorld(peers=1, open_peers=49 if os.getenv("PEERS") == "50" else 9, auto_start=False)

    def view(self, peer):
        return json.loads(self.world.owc(peer, "board", "--json"))

    def agree(self, peers, expected, matched=False):
        deadline = time.monotonic() + 90
        with ThreadPoolExecutor(max_workers=10) as pool:
            while True:
                views = list(pool.map(self.view, peers))
                board = views[0]["board"]
                offers = {row["peerId"]: row["storageOffered"] for row in board}
                if (offers == expected and len(board) == len(expected)
                        and all(view["board"] == board for view in views)
                        and (not matched or all(view["caughtUpWithNeighbour"] and view["lastMatchedNeighbourAtSeconds"] for view in views))):
                    return board
                self.assertLess(time.monotonic(), deadline, [(p, len(v["board"]), v["caughtUpWithNeighbour"]) for p, v in zip(peers, views)])
                time.sleep(0.1)

    def change(self, peer, offer):
        run("docker", "exec", "-i", self.world.container(peer), "tee", "/root/.local/share/owc/peer/contribution.json",
            input=json.dumps({"disk_bytes": offer}))

    def test_peers_agree_after_joining_changing_an_offer_reconnecting_restarting_and_stopping(self):
        world = self.world
        peers = world.open_peers[:3] + world.home_peers + world.open_peers[3:]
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
            if i not in (1, 4, 10, 50):
                continue
            group = peers[:i]
            self.agree([peer], expected)
            board = self.agree(group, expected, matched=i > 1)
            self.assertTrue(all(row["postedAtSeconds"] > 0 and row["softwareVersion"] and row["bytesStored"] >= 0 for row in board))
            self.assertIn(identity[:12], world.owc(peer, "board"))
            self.assertIn(identity, world.owc(peer, "board", "--full"))
            expected[identity] += 123
            self.change(peer, expected[identity])
            self.agree(group, expected)
            if i > 1:
                world.set_rules(peer, "table ip owc_cut {\n chain blocked { type filter hook output priority -10; oifname != lo drop; }\n chain isolated { type filter hook input priority -10; iifname != lo drop; }\n}\n")
                expected[identity] += 123
                self.change(peer, expected[identity])
                self.agree([peer], expected)
                self.assertNotEqual(self.view(peers[0])["board"], self.view(peer)["board"])
                world.set_rules(peer, "")
                self.agree(group, expected)
            else:
                self.assertFalse(self.view(peer)["caughtUpWithNeighbour"])
            world.kill_peer(peer)
            world.owc(peer, "peer", "start")
            self.agree(group, expected, matched=i > 1)
            if i == 1:
                continue
            world.kill_peer(peer)
            world.advance(stay_up // 2)
            self.assertIn(identity, {row["peerId"] for row in self.view(peers[0])["board"]})
            world.advance(stay_up // 2)
            del expected[identity]
            self.agree(group[:-1], expected)
            if i < len(peers):
                world.owc(peer, "peer", "start")
                expected[identity] = offer + 246
