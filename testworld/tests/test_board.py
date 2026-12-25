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
        for peer in [*self.peers, "server"]:
            service = settings["services"][peer]
            service["volumes"].append(f"{self.clock}:/clock:ro")
            service.setdefault("environment", {}).update({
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
        self.world.replace_file(peer, "/root/.local/share/owc/peer/contribution.json", json.dumps({"disk_bytes": offer}))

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


class OneWrongClock(BoardWorld):
    def compose(self, target):
        settings = super().compose(target)
        del settings["services"]["server"]["environment"]["LD_PRELOAD"]
        for peer in self.peers:
            env = settings["services"][peer]["environment"]
            if peer != self.peers[0]:
                del env["LD_PRELOAD"]
            page = f"http://{self.server_address}:8090/"
            env["OWC_TEST_CHECK_PAGES"] = f"{page},http://size.test:8090/"
        return settings


class ClockCheck(WorldTest):
    world = OneWrongClock(peers=0, open_peers=3, auto_start=False)

    def test_a_locked_peer_stays_on_the_board_and_keeps_the_saved_board(self):
        world = self.world
        a, b, c = world.peers
        run("docker", "exec", "--detach", world.container("server"), "python3", "-m", "http.server",
            "8090", "--directory", "/tmp")
        world.owc(a, "network", "create", "--yes", "--no-start", "--report-stay-up-seconds", "86400")
        world.owc(a, "peer", "start")
        for peer in (b, c):
            world.join(peer, world.owc(a, "network", "invite").strip(), "--no-start")
            world.owc(peer, "peer", "start")
        self.board(world.peers)
        identity = json.loads(world.owc(a, "status", "--json"))["peer"]["peerId"]
        problem = "This computer's clock is 26 hours ahead. Set it to the right time."

        def locked(peer):
            deadline = time.monotonic() + 90
            while True:
                view = json.loads(world.owc(peer, "board", "--json"))
                rows = view["board"]
                if (len(rows) == 3 and (peer != a or view["clockProblem"] == problem)
                        and [row["peerId"] for row in rows if not row["rendersPages"]] == [identity]):
                    self.assertTrue(all(abs(row["postedAtSeconds"] - time.time()) < 300 for row in rows))
                    return
                self.assertLess(time.monotonic(), deadline, view)

        world.advance(26 * 3600)
        for peer in world.peers:
            locked(peer)
        for args in (["sql", "SELECT 1"], ["query", "terms"], ["crawl", "http://size.test/terms", "--limit", "1"]):
            code, message = world.run_owc(a, args)
            self.assertNotEqual(code, 0)
            self.assertIn(problem, message)
        self.assertIn("3 of 3 peers answered", world.owc(b, "sql", "SELECT count(*) FROM captures"))
        world.owc(b, "peer", "stop")
        world.owc(c, "peer", "stop")
        world.owc(a, "peer", "stop")
        world.owc(a, "peer", "start")
        locked(a)
        counter = run("docker", "exec", world.container(a), "cat", "/root/.local/share/owc/peer/peer-report-counter.json")
        self.assertLess(abs(int(counter) / 1_000_000 - time.time()), 300)
        world.owc(b, "peer", "start")
        world.owc(c, "peer", "start")
        world.advance(-26 * 3600)
        self.board(world.peers)
        world.owc(a, "crawl", "http://size.test/terms", "--limit", "1")
        self.wait_for_count(a, "SELECT count(*) FROM captures", 1, 30)
