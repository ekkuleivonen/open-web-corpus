import time

from testworld.world import CANARY_PORT, ROUTER, World, WorldTest


def parse_status(output):
    parsed = {}
    for line in output.splitlines():
        if " " in line:
            key, value = line.split(" ", 1)
            parsed[key] = value
    return parsed


def wait_for_status_field(world, peer, field, expected, timeout=20.0):
    deadline = time.monotonic() + timeout
    last = {}
    while time.monotonic() < deadline:
        last = parse_status(world.owc(peer, "status"))
        if last.get(field) == expected:
            return last
        time.sleep(0.25)
    raise AssertionError(f"{peer} never reached {field}={expected!r}; last status: {last}")


def wait_for_mappings(world, non_empty, timeout=15.0):
    deadline = time.monotonic() + timeout
    last = []
    while time.monotonic() < deadline:
        last = world.router_mappings()
        if bool(last) == non_empty:
            return last
        time.sleep(0.2)
    raise AssertionError(f"router mappings non_empty={non_empty} not met; last: {last}")


class UpnpRouterOpensAndClosesPort(WorldTest):
    world = World(peers=1, open_peers=2, router="upnp", auto_start=False)

    def test_peer_opens_port_verifies_open_accepts_inbound_and_unmaps_on_stop(self):
        world = self.world
        network_id = world.create_network("open-1")
        world.start_peer("open-1", "--listen", "/ip4/0.0.0.0/udp/4001/quic-v1", "--no-port-map")
        seed = f"/ip4/{world.peer_address('open-1')}/udp/4001/quic-v1"

        world.join_and_approve("open-1", "laptop-1", seed, network_id, "--seed", seed)
        status = wait_for_status_field(world, "laptop-1", "reach", "open", timeout=25.0)
        external = status["external"].split(", ")[0]
        self.assertTrue(external.startswith(f"/ip4/{world.router_outside}/udp/"), status)
        self.assertTrue(status.get("mapped", "").startswith("port "), status)
        self.assertTrue(world.router_mappings())

        world.join_and_approve("open-1", "open-2", external, network_id, "--seed", external, "--no-port-map")
        wait_for_status_field(world, "open-2", "peers", "1", timeout=15.0)
        wait_for_status_field(world, "laptop-1", "peers", "2", timeout=15.0)

        world.owc("laptop-1", "peer", "stop")
        self.assertEqual(world.router_mappings(), [])


class CgnatRouterIsRejectedEarly(WorldTest):
    world = World(peers=1, open_peers=1, router="cgnat", auto_start=False)

    def test_peer_behind_cgnat_skips_upnp_mapping_and_reports_closed(self):
        world = self.world
        network_id = world.create_network("open-1")
        world.start_peer("open-1", "--listen", "/ip4/0.0.0.0/udp/4001/quic-v1", "--no-port-map")
        seed = f"/ip4/{world.peer_address('open-1')}/udp/4001/quic-v1"

        world.join_and_approve("open-1", "laptop-1", seed, network_id, "--seed", seed)
        status = wait_for_status_field(world, "laptop-1", "reach", "closed", timeout=25.0)
        self.assertNotIn("external", status)
        self.assertTrue(status.get("router", "").startswith("carrier NAT (100.64."), status)
        self.assertIn("carrier NAT", status.get("hint", ""), status)
        self.assertNotIn("enable UPnP", status.get("hint", ""), status)
        self.assertEqual(world.router_mappings(), [])


class UpnpBlockedCatchesFalseOpen(WorldTest):
    world = World(peers=1, open_peers=1, router="upnp_blocked", auto_start=False)

    def test_peer_with_working_upnp_behind_blocked_inbound_reports_closed_and_unmaps(self):
        world = self.world
        network_id = world.create_network("open-1")
        world.start_peer("open-1", "--listen", "/ip4/0.0.0.0/udp/4001/quic-v1", "--no-port-map")
        seed = f"/ip4/{world.peer_address('open-1')}/udp/4001/quic-v1"

        world.join_and_approve("open-1", "laptop-1", seed, network_id, "--seed", seed)
        self.assertTrue(wait_for_mappings(world, non_empty=True, timeout=15.0))
        status = wait_for_status_field(world, "laptop-1", "reach", "closed", timeout=25.0)
        self.assertNotIn("external", status)
        self.assertTrue(status.get("mapped", "").startswith("port "), status)
        self.assertIn("incoming traffic did not reach", status.get("hint", ""), status)

        world.owc("laptop-1", "peer", "stop")
        self.assertEqual(world.router_mappings(), [])


class RefusesPrivateUdpSeeds(WorldTest):
    world = World(peers=1, open_peers=0, router="closed", auto_start=False)

    def test_shipped_peer_refuses_loopback_and_router_udp_seeds(self):
        world = self.world
        world.send_udp_without_owc("laptop-1", "127.0.0.1", CANARY_PORT)
        world.send_udp_without_owc("laptop-1", world.router_address, 80)

        deadline = time.monotonic() + 5.0
        baseline = {}
        while time.monotonic() < deadline:
            baseline = world.canary_visits()
            if len(baseline["laptop-1"]) >= 1 and len(baseline[ROUTER]) >= 1:
                break
            time.sleep(0.1)
        self.assertGreaterEqual(len(baseline["laptop-1"]), 1, baseline)
        self.assertGreaterEqual(len(baseline[ROUTER]), 1, baseline)

        world.create_network("laptop-1")
        world.start_peer(
            "laptop-1",
            "--seed", f"/ip4/127.0.0.1/udp/{CANARY_PORT}/quic-v1",
            "--seed", f"/ip4/{world.router_address}/udp/80/quic-v1",
            "--no-port-map",
        )
        time.sleep(1.5)
        status = parse_status(world.owc("laptop-1", "status"))
        self.assertEqual(status.get("reach"), "unknown", status)
        self.assertEqual(status.get("peers"), "0", status)
        self.assertEqual(world.canary_visits(), baseline)
