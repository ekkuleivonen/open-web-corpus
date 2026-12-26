import json
import time

from testworld.world import World, WorldTest


class InvitationContacts(WorldTest):
    world = World(peers=0, open_peers=3, auto_start=False)

    def test_a_new_peer_stays_alone_while_the_inviter_is_off(self):
        steady, inviter, newcomer = self.world.peers
        self.start_network(steady, inviter)
        ticket = self.world.owc(inviter, 'network', 'invite').strip()
        self.world.owc(inviter, 'peer', 'stop')
        self.world.join(newcomer, ticket)
        time.sleep(30)
        self.assertEqual(self.neighbours(newcomer), {})
        self.assertEqual(self.pages(newcomer), 0)

    def start_network(self, steady, inviter):
        self.world.start_lookup()
        self.world.test_settings = {'uptime_days': [24] * 30}
        self.world.owc(steady, 'network', 'create', '--yes', '--name', 'News')
        self.world.test_settings = {}
        self.world.join(inviter, self.world.owc(steady, 'network', 'invite').strip())
        self.board([steady, inviter])
        for peer in (steady, inviter):
            self.world.publish(peer)
        self.world.owc(steady, 'crawl', 'http://big.test/', '--limit', '1')
        for peer in (steady, inviter):
            self.wait_for_count(peer, 'SELECT count(*) FROM pages', 1, timeout=30)

    def neighbours(self, peer):
        return json.loads(self.world.owc(peer, 'status', '--json'))['peer']['neighbours']

    def pages(self, peer):
        return int(self.world.owc(peer, 'sql', 'SELECT count(*) FROM pages').splitlines()[1])
