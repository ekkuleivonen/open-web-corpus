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

    def now(self):
        return time.time() + self.world.offset

    def start(self, peer, joining=False):
        self.started = time.monotonic()
        before = self.now()
        self.world.owc(peer, "peer", "start")
        if joining:
            self.joined = before - 5, self.now() + 5

    def restart(self, peer):
        self.world.owc(peer, "peer", "stop")
        self.start(peer)
        uptime = self.peer(peer)["uptime"]
        earliest, latest = self.joined
        self.assertGreaterEqual(uptime["sinceSeconds"], earliest)
        self.assertLessEqual(uptime["sinceSeconds"], latest)
        return uptime["last7Days"]["onSeconds"], uptime["last7Days"]["offSeconds"]

    def test_a_peer_records_the_hours_it_was_stopped_or_without_internet(self):
        world = self.world
        a, b = world.peers
        began = time.monotonic()
        world.owc(a, "network", "create", "--yes", "--no-start")
        world.owc(a, "peer", "start")
        world.join(b, world.owc(a, "network", "invite").strip(), "--no-start")
        self.start(b, joining=True)
        self.settle(b)
        first_on, first_off = self.restart(b)
        self.assertGreater(first_on, 0)
        self.assertLess(first_off, time.monotonic() - began)

        self.settle(b)
        world.owc(b, "peer", "stop")
        world.advance(5 * HOUR)
        self.start(b)
        self.settle(b)
        on, off = self.restart(b)
        self.assertGreater(on, first_on)
        self.assertGreaterEqual(off, 5 * HOUR - 5)
        self.assertLess(off, 5 * HOUR + time.monotonic() - began)

        started = self.started
        self.settle(b)
        world.set_rules(b, CUT)
        self.until(lambda: not self.peer(b)["connections"])
        time.sleep(10)
        world.owc(b, "peer", "stop")
        world.set_rules(b, "")
        world.owc(b, "peer", "start")
        cut = self.peer(b)["uptime"]["last7Days"]
        self.assertLessEqual(cut["onSeconds"] - on, time.monotonic() - started - 9)
        self.assertGreaterEqual(cut["offSeconds"] - off, 9)
        self.assertIn("Uptime:", world.owc(b, "status"))

        self.settle(b)
        world.owc(b, "network", "create", "--yes", "--replace", "--no-start")
        self.start(b, joining=True)
        self.settle(b, neighbours=False)
        self.restart(b)
