from concurrent.futures import ThreadPoolExecutor
from datetime import datetime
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
                "FAKETIME_FORCE_MONOTONIC_FIX": "0",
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
        world.test_settings = {"report_stay_up_seconds": stay_up}
        for i, peer in enumerate(peers, 1):
            offer = i * 1000000
            if i == 1:
                world.owc(peer, "network", "create", "--yes", "--no-start", "--disk-bytes", str(offer))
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
            self.set_clock(peer, 0)
            env["FAKETIME_TIMESTAMP_FILE"] = f"/clock/{peer}"
            page = f"http://{self.server_address}:8081/"
            env["OWC_TEST_CHECK_PAGES"] = f"{page},http://size.test:8081/"
        return settings

    def set_clock(self, peer, hours):
        pending = self.clock / "next-offset"
        pending.write_text(f"+{hours * 3600}\n")
        pending.replace(self.clock / peer)


class ClockCheck(WorldTest):
    world = OneWrongClock(peers=0, open_peers=3, auto_start=False)

    problem = "Wrong clock. This computer's clock is 26 hours ahead. Set the right time or time zone."

    def start(self, peers):
        world = self.world
        a, *others = peers
        world.test_settings = {"report_stay_up_seconds": 86400, "site_requests_per_second": 1}
        world.owc(a, "network", "create", "--yes", "--no-start")
        world.owc(a, "peer", "start")
        for peer in others:
            world.join(peer, world.owc(a, "network", "invite").strip(), "--no-start")
            world.owc(peer, "peer", "start")
        return self.board(peers)

    def test_a_locked_peer_stays_on_the_board_and_keeps_the_saved_board(self):
        world = self.world
        a, b, c = world.peers
        board = self.start(world.peers)
        identity = json.loads(world.owc(a, "status", "--json"))["peer"]["peerId"]
        problem = self.problem

        def locked(peer, reason="wrongClock"):
            deadline = time.monotonic() + 90
            while True:
                view = json.loads(world.owc(peer, "board", "--json"))
                rows = view["board"]
                if (len(rows) == 3 and (peer != a or view["clockProblem"] == problem)
                        and [row["peerId"] for row in rows if not row["rendersPages"]] == [identity]
                        and all(row["lockReason"] == reason for row in rows if row["peerId"] == identity)):
                    self.assertTrue(all(abs(row["postedAtSeconds"] - time.time()) < 300 for row in rows))
                    return
                self.assertLess(time.monotonic(), deadline, view)

        world.set_clock(a, 26)
        for peer in world.peers:
            locked(peer)
        board_text = world.owc(b, "board")
        self.assertIn("wrong clock", board_text)
        self.assertNotIn("cannot render pages", board_text)
        for args in (["sql", "SELECT 1"], ["query", "terms"], ["crawl", "http://size.test/terms", "--limit", "1"]):
            code, message = world.run_owc(a, args)
            self.assertNotEqual(code, 0)
            self.assertIn(problem, message)
        self.assertIn("3 of 3 peers answered", world.owc(b, "sql", "SELECT count(*) FROM captures"))
        ranks = self.ranking(a, board, [f"site-{i}.test" for i in range(40)])
        site = next(site for site, peers in ranks.items() if peers[0] == identity)
        world.owc(b, "crawl", f"http://{site}/", "--limit", "1")
        chunks = run("docker", "exec", world.container(a), "find", "/root/.local/share/owc/peer/archive",
                     "-name", "open-*.warc.gz", "-printf", "%f\n").splitlines()
        self.assertTrue(chunks)
        for chunk in chunks:
            self.assertLess(abs(int(chunk[5:-8]) / 1e9 - time.time()), 300)
        world.owc(b, "peer", "stop")
        world.owc(c, "peer", "stop")
        world.owc(a, "peer", "stop")
        path = "/root/.local/share/owc/peer/board.json"

        def saved_board():
            return json.loads(run("docker", "exec", world.container(a), "cat", path))

        saved = saved_board()
        offline = ("table ip owc_cut {\n chain offline { type filter hook output priority -10; "
                   f"ip daddr {world.server_address} reject; }}\n}}\n")
        world.set_rules(a, offline)
        world.owc(a, "peer", "start")
        deadline = time.monotonic() + 45
        while not json.loads(world.owc(a, "status", "--json"))["peer"]["browser"]["checkedAt"]:
            self.assertLess(time.monotonic(), deadline)
        self.assertEqual(len(json.loads(world.owc(a, "board", "--json"))["board"]), 3)
        world.owc(a, "peer", "stop")
        renewed = saved_board()
        self.assertEqual(len(renewed), 3)
        self.assertEqual(sum(report in renewed for report in saved), 2)
        world.set_rules(a, "")
        world.owc(a, "peer", "start")
        locked(a)
        counter = run("docker", "exec", world.container(a), "cat", "/root/.local/share/owc/peer/peer-report-counter.json")
        self.assertLess(abs(int(counter) / 1_000_000 - time.time()), 300)
        world.owc(b, "peer", "start")
        world.owc(c, "peer", "start")
        world.set_clock(a, 0)
        self.board(world.peers)
        world.owc(a, "crawl", "http://size.test/terms", "--limit", "1")
        self.wait_for_count(a, "SELECT count(*) FROM captures", 2, 30)
        self.check_dates(a, 2)
        world.owc(a, "peer", "stop")
        world.set_rules(a, offline)
        world.owc(a, "peer", "start")
        for peer in (b, c):
            locked(peer, reason="noInternet")
        offline_board = world.owc(b, "board")
        self.assertIn("no internet", offline_board)
        self.assertNotIn("cannot render pages", offline_board)
        self.assertIn("3 of 3 peers answered", world.owc(b, "sql", "SELECT count(*) FROM captures"))

    def check_dates(self, peer, minimum):
        answer = self.world.owc(peer, "sql", "SELECT observed_at FROM captures")
        dates = [datetime.fromisoformat(line).timestamp() for line in answer.splitlines()[1:-1]]
        self.assertGreaterEqual(len(dates), minimum)
        for date in dates:
            self.assertLess(abs(date - time.time()), 300)

    def test_a_lone_dispatcher_pauses_and_dates_the_next_page_after_recovery(self):
        self.jump_during_crawl(self.world.peers[:1])

    def test_the_next_dispatcher_collects_while_the_first_has_the_wrong_time(self):
        self.jump_during_crawl(self.world.peers)

    def jump_during_crawl(self, peers):
        world = self.world
        board = self.start(peers)
        names = {json.loads(world.owc(p, "status", "--json"))["peer"]["peerId"]: p for p in peers}
        dispatch = self.ranking(peers[0], board, ["big.test"], "dispatch")["big.test"]
        dispatcher = names[dispatch[0]]
        asker = next((p for p in peers if p != dispatcher), dispatcher)
        backup = names[dispatch[1]] if len(peers) > 1 else dispatcher
        with ThreadPoolExecutor(1) as pool:
            crawl = pool.submit(world.run_owc, asker, ["crawl", "http://big.test/*", "--limit", "8"])
            deadline = time.monotonic() + 90
            while True:
                saved = run("docker", "exec", world.container(backup), "python3", "-c", """
import json, pathlib
files = pathlib.Path('/root/.local/share/owc/peer/dispatch').glob('*.v1.json')
print(max((json.loads(p.read_text())['checkpoint']['matched'] for p in files), default=0))
""")
                if int(saved) >= 2:
                    break
                self.assertFalse(crawl.done())
                self.assertLess(time.monotonic(), deadline)
            self.assertFalse(crawl.done())
            world.set_clock(dispatcher, 26)
            try:
                while json.loads(world.owc(dispatcher, "board", "--json"))["clockProblem"] != self.problem:
                    self.assertLess(time.monotonic(), deadline)
                if len(peers) == 1:
                    entry, = json.loads(world.owc(asker, "crawl", "list", "--json"))
                    self.assertEqual(entry["state"], "waiting")
                    self.assertEqual(entry["reason"], self.problem)
                    code, result = crawl.result(timeout=90)
                    self.assertNotEqual(code, 0, result)
                    self.assertIn("Crawl paused.", result)
                else:
                    code, result = crawl.result(timeout=90)
                    self.assertEqual(code, 0, result)
                    self.assertIn("8 pages captured", result)
                    self.wait_for_count(asker, "SELECT count(*) FROM captures", 8, 45)
                    self.check_dates(asker, 8)
            finally:
                world.set_clock(dispatcher, 0)
            self.board(peers)
        if len(peers) == 1:
            self.wait_for_count(dispatcher, "SELECT count(*) FROM captures", 8, 45)
            self.check_dates(dispatcher, 8)
        world.owc(dispatcher, "crawl", "http://big.test/", "--limit", "1")
        self.wait_for_count(dispatcher, "SELECT count(*) FROM captures", 9, 30)
        self.check_dates(dispatcher, 9)
