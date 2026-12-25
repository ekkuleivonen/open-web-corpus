import json
import time

from testworld.tests.test_board import BoardWorld
from testworld.world import WorldTest

HOUR = 3600
CUT = ("table ip owc_cut {\n chain leaving { type filter hook output priority -10; oifname != lo drop; }\n"
       " chain arriving { type filter hook input priority -10; iifname != lo drop; }\n}\n")


class UptimeRecord(WorldTest):
    world = BoardWorld(peers=0, open_peers=2, auto_start=False)

    def peer(self, peer):
        return json.loads(self.world.owc(peer, "status", "--json"))["peer"]

    def until(self, ready):
        deadline = time.monotonic() + 60
        while not ready():
            self.assertLess(time.monotonic(), deadline)
            time.sleep(0.5)

    def settle(self, peer, neighbours=True):
        def ready():
            status = self.peer(peer)
            return status["complete"] and not status["browser"]["problem"] and bool(status["connections"]) == neighbours

        self.until(ready)
        time.sleep(2)

    def restart(self, peer):
        self.world.owc(peer, "peer", "stop")
        self.world.owc(peer, "peer", "start")
        uptime = self.peer(peer)["uptime"]
        self.assertAlmostEqual(uptime["sinceSeconds"], self.joined, delta=60)
        return uptime["last7Days"]["onSeconds"], uptime["last7Days"]["offSeconds"]

    def now(self):
        return time.time() + self.world.offset

    def test_a_peer_records_the_hours_it_was_stopped_or_without_internet(self):
        world = self.world
        a, b = world.peers
        world.owc(a, "network", "create", "--yes", "--no-start")
        world.owc(a, "peer", "start")
        world.join(b, world.owc(a, "network", "invite").strip(), "--no-start")
        self.joined = self.now()
        world.owc(b, "peer", "start")
        self.settle(b)
        self.assertIsNone(self.peer(b)["uptime"])
        first_on, first_off = self.restart(b)
        self.assertGreater(first_on, 0)
        self.assertEqual(first_off, 0)

        self.settle(b)
        world.owc(b, "peer", "stop")
        world.advance(5 * HOUR)
        world.owc(b, "peer", "start")
        self.settle(b)
        on, off = self.restart(b)
        self.assertGreater(on, first_on)
        self.assertGreaterEqual(off, 5 * HOUR)
        self.assertLess(off, 5 * HOUR + 60)

        started = time.monotonic()
        self.settle(b)
        world.set_rules(b, CUT)
        self.until(lambda: not self.peer(b)["connections"])
        time.sleep(10)
        ran = time.monotonic() - started
        world.owc(b, "peer", "stop")
        world.set_rules(b, "")
        world.owc(b, "peer", "start")
        cut = self.peer(b)["uptime"]["last7Days"]
        self.assertLessEqual(cut["onSeconds"] - on, ran - 9)
        self.assertGreaterEqual(cut["offSeconds"] - off, 9)
        self.assertIn("Uptime:", world.owc(b, "status"))

        self.settle(b)
        world.owc(b, "network", "create", "--yes", "--replace", "--no-start")
        self.joined = self.now()
        world.owc(b, "peer", "start")
        self.settle(b, neighbours=False)
        self.assertIsNone(self.peer(b)["uptime"])
        world.owc(b, "peer", "stop")
        world.owc(b, "peer", "start")
        self.assertAlmostEqual(self.peer(b)["uptime"]["sinceSeconds"], self.joined, delta=60)
