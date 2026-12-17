import unittest

from testworld.world import World


class Comparison(unittest.TestCase):
    def test_fifty_open_peers_do_not_take_a_router_address(self):
        world = World(peers=0, open_peers=50, routers=['closed'] * 4)
        world.number = 0
        addresses = [world.peer_address(p) for p in world.peers]
        addresses.extend(world.router_outside_for(i) for i in range(4))
        self.assertEqual(len(set(addresses)), len(addresses))
