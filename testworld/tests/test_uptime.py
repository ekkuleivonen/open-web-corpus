import json
import time

from testworld.tests.test_board import BoardWorld
from testworld.world import WorldTest, run

HOUR = 3600
RECORD = "/root/.local/share/owc/peer/uptime.json"
CUT = ("table ip owc_cut {\n chain leaving { type filter hook output priority -10; oifname != lo drop; }\n"
       " chain arriving { type filter hook input priority -10; iifname != lo drop; }\n}\n")


class UptimeRecord(WorldTest):
    world = BoardWorld(peers=0, open_peers=2, auto_start=False)

    def peer(self, peer):
        return json.loads(self.world.owc(peer, "status", "--json"))["peer"]

    def until(self, ready):
        deadline = time.monotonic() + 90
        while not ready():
            self.assertLess(time.monotonic(), deadline)
            time.sleep(0.5)

    def settle(self, peer, neighbours=True):
        def ready():
            status = self.peer(peer)
            return status["complete"] and not status["browser"]["problem"] and bool(status["connections"]) == neighbours

        self.until(ready)
        time.sleep(2)

    def now(self):
        return time.time() + self.world.offset

    def begin(self, peer, join):
        earliest = self.now() - 5
        join()
        self.joined = earliest, self.now() + 5
        time.sleep(15)
        self.start(peer)

    def start(self, peer):
        self.started = time.monotonic()
        self.world.owc(peer, "peer", "start")

    def stop(self, peer):
        self.world.owc(peer, "peer", "stop")
        _, record = json.loads(run("docker", "exec", self.world.container(peer), "cat", RECORD))
        earliest, latest = self.joined
        self.assertGreaterEqual(record["since"], earliest)
        self.assertLessEqual(record["since"], latest)
        self.assertEqual(record["waiting"], [])
        stretches = record["stretches"]
        return sum(s for s in stretches if s > 0), -sum(s for s in stretches if s < 0)

    def test_a_peer_records_the_hours_it_was_stopped_or_without_internet(self):
        world = self.world
        a, b = world.peers
        began = time.monotonic()
        world.owc(a, "network", "create", "--yes", "--no-start")
        world.owc(a, "peer", "start")
        ticket = world.owc(a, "network", "invite").strip()
        self.begin(b, lambda: world.join(b, ticket, "--no-start"))
        self.settle(b)
        first_on, first_off = self.stop(b)
        self.assertGreater(first_on, 0)
        self.assertGreaterEqual(first_off, 9)
        self.assertLess(first_off, time.monotonic() - began)

        world.advance(5 * HOUR)
        self.start(b)
        self.settle(b)
        on, off = self.stop(b)
        self.assertGreater(on, first_on)
        self.assertGreaterEqual(off - first_off, 5 * HOUR - 5)
        self.assertLess(off, 5 * HOUR + time.monotonic() - began)

        self.start(b)
        self.assertIsNone(self.peer(b)["uptime"])
        self.assertIn("not known yet", world.owc(b, "status"))
        self.settle(b)
        world.set_rules(b, CUT)
        self.until(lambda: not self.peer(b)["connections"])
        time.sleep(10)
        self.until(lambda: self.peer(b)["uptime"])
        self.assertIn("% over 7 days", world.owc(b, "status"))
        cut_on, cut_off = self.stop(b)
        self.assertLessEqual(cut_on - on, time.monotonic() - self.started - 9)
        self.assertGreaterEqual(cut_off - off, 9)
        world.set_rules(b, "")

        self.start(b)
        self.settle(b)
        self.begin(b, lambda: world.owc(b, "network", "create", "--yes", "--replace", "--no-start"))
        self.settle(b, neighbours=False)
        self.stop(b)
