import unittest

from testworld.world import World


class Comparison(unittest.TestCase):
    def test_fifty_open_peers_do_not_take_a_router_address(self):
        world = World(peers=0, open_peers=50, routers=['closed'] * 4)
        world.number = 0
        addresses = [world.peer_address(p) for p in world.peers]
        addresses.extend(world.router_outside_for(i) for i in range(4))
        self.assertEqual(len(set(addresses)), len(addresses))

    def test_small_sites_are_distinct_sites_not_subdomains_of_replay_test(self):
        from testserver.app import App
        from testworld.pages import pages
        from urllib.parse import urlsplit

        app = App()
        app.hosts = app._hosts()
        manifest = pages(app, 'small', 1000)
        self.assertEqual(len({urlsplit(url).hostname.split('.')[-2] for url in manifest}), 1000)
        for url, source in manifest.items():
            entry = app.replay.by_address[urlsplit(url).hostname, '/']
            self.assertEqual(source, f'{entry.batch}/{entry.id}')
