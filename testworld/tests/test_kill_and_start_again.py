from testworld.tests.test_open_lines import parse_status, wait_for_status
from testworld.world import World, WorldTest


def connected(status):
    listed = status.get("connected", "").removeprefix("peers ")
    return {entry.split(" ")[0] for entry in listed.split(", ") if entry}


class KillAndStartAgain(WorldTest):
    world = World(peers=1, open_peers=1, auto_start=False)

    def test_a_killed_peer_is_seen_gone_and_comes_back_as_itself(self):
        world = self.world
        seed = f"/ip4/{world.peer_address('open-1')}/udp/4001/quic-v1"
        network_id = world.create_network("open-1")
        world.start_peer("open-1", "--listen", "/ip4/0.0.0.0/udp/4001/quic-v1", "--no-port-map")
        world.join_and_approve("open-1", "laptop-1", seed, network_id, "--seed", seed, "--no-port-map")
        opener = parse_status(world.owc("open-1", "status"))["peer"]
        wait_for_status(world, "laptop-1", lambda s: opener in connected(s), "laptop-1 connected to open-1")

        world.kill_peer("open-1")
        wait_for_status(world, "laptop-1", lambda s: opener not in connected(s), "laptop-1 sees open-1 gone")
        self.assertNotEqual(world.diary("open-1")[-1]["what"], "peer_stopped")

        world.start_again("open-1")
        self.assertEqual(parse_status(world.owc("open-1", "status"))["peer"], opener)
        wait_for_status(world, "laptop-1", lambda s: opener in connected(s), "laptop-1 connected to open-1 again")

        world.owc("open-1", "peer", "stop")
        self.assertEqual(world.diary("open-1")[-1]["what"], "peer_stopped")
        world.start_again("open-1")
        wait_for_status(world, "laptop-1", lambda s: opener in connected(s), "laptop-1 connected to open-1 after a stop")
