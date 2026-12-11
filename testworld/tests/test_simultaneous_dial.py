import time

from testworld.tests.test_open_lines import start_open_cluster, wait_for_status
from testworld.world import World, WorldTest


class EasyPeersConnectDirectlyThroughOpenLine(WorldTest):
    world = World(peers=2, open_peers=2, routers=["closed", "closed"], auto_start=False)

    def test_two_closed_peers_behind_separate_easy_routers_connect_directly(self):
        world = self.world
        addrs, ids = start_open_cluster(world, ["open-1", "open-2"])

        world.join_and_approve("open-1", "laptop-1", addrs["open-1"], world.network_id, "--seed", addrs["open-1"], "--no-port-map")
        world.join_and_approve("open-1", "laptop-2", addrs["open-1"], world.network_id, "--seed", addrs["open-1"], "--no-port-map")

        status1 = wait_for_status(
            world,
            "laptop-1",
            lambda s: s.get("reach") in ("closed", "easy", "hard") and ids["open-1"] in s.get("open_lines", []),
            "laptop-1 registered with open-1",
        )
        status2 = wait_for_status(
            world,
            "laptop-2",
            lambda s: s.get("reach") in ("closed", "easy", "hard") and ids["open-1"] in s.get("open_lines", []),
            "laptop-2 registered with open-1",
        )
        laptop1_id = status1["peer"]
        laptop2_id = status2["peer"]

        world.punch("laptop-1", addrs["open-1"], laptop2_id)

        world.owc("open-1", "peer", "stop")
        wait_for_status(
            world,
            "laptop-1",
            lambda s: ids["open-1"] not in s.get("open_lines", []),
            "laptop-1 sees open-1 stopped",
        )
        wait_for_status(
            world,
            "laptop-2",
            lambda s: ids["open-1"] not in s.get("open_lines", []),
            "laptop-2 sees open-1 stopped",
        )

        world.send_direct("laptop-1", laptop2_id, "direct easy-to-easy")
        self.assertEqual(
            world.take_messages("laptop-2"),
            [{"from": laptop1_id, "payload": "direct easy-to-easy"}],
        )
        world.send_direct("laptop-2", laptop1_id, "reply easy-to-easy")
        self.assertEqual(
            world.take_messages("laptop-1"),
            [{"from": laptop2_id, "payload": "reply easy-to-easy"}],
        )


class HardRouterPunchReportsDirectFailed(WorldTest):
    world = World(peers=2, open_peers=2, routers=["closed", "symmetric"], auto_start=False)

    def test_punch_to_hard_router_reports_direct_failed(self):
        world = self.world
        addrs, ids = start_open_cluster(world, ["open-1", "open-2"])

        world.join_and_approve("open-1", "laptop-1", addrs["open-1"], world.network_id, "--seed", addrs["open-1"], "--no-port-map")
        world.join_and_approve("open-1", "laptop-2", addrs["open-1"], world.network_id, "--seed", addrs["open-1"], "--no-port-map")

        wait_for_status(
            world,
            "laptop-1",
            lambda s: s.get("reach") in ("closed", "easy", "hard") and ids["open-1"] in s.get("open_lines", []),
            "laptop-1 registered with open-1",
        )
        status2 = wait_for_status(
            world,
            "laptop-2",
            lambda s: s.get("reach") in ("closed", "easy", "hard") and ids["open-1"] in s.get("open_lines", []),
            "laptop-2 registered with open-1",
        )
        laptop2_id = status2["peer"]

        started = time.monotonic()
        ok, error = world.try_punch("laptop-1", addrs["open-1"], laptop2_id)
        elapsed = time.monotonic() - started
        self.assertFalse(ok, "simultaneous dial against hard router should fail")
        self.assertEqual(error.get("kind"), "direct_failed", error)
        self.assertLess(elapsed, 15.0, f"failed simultaneous dial took too long: {elapsed:.2f}s")
