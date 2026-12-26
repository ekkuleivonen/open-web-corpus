import json
import time
from concurrent.futures import ThreadPoolExecutor

from testworld.world import World, WorldTest

PAGES = 'SELECT count(*) FROM pages'
NONE_ANSWERED = 'None of the contacts in your invitation has answered yet'


class InvitationContacts(WorldTest):
    world = World(peers=0, open_peers=4, auto_start=False)

    def test_a_new_peer_finds_a_page_through_a_contact_while_the_inviter_is_off(self):
        steady, inviter, newcomer, _ = self.world.peers
        ids, ticket = self.start_network(steady, inviter)
        self.world.owc(inviter, 'peer', 'stop')
        self.world.join(newcomer, ticket)
        self.wait_for_neighbours(newcomer, {ids[steady]}, 30)
        self.wait_for_a_page(newcomer)

    def test_a_new_peer_joins_through_the_inviter_while_the_other_contacts_are_off(self):
        steady, inviter, newcomer, _ = self.world.peers
        ids, ticket = self.start_network(steady, inviter)
        self.world.owc(steady, 'peer', 'stop')
        self.world.join(newcomer, ticket)
        self.wait_for_neighbours(newcomer, {ids[inviter]}, 30)

    def test_a_new_peer_says_no_contact_answers_and_connects_when_one_returns(self):
        steady, inviter, newcomer, _ = self.world.peers
        ids, ticket = self.start_network(steady, inviter)
        self.stop(steady, inviter)
        self.world.join(newcomer, ticket)
        self.assertIn(NONE_ANSWERED, self.world.logs(newcomer))
        self.assertIn('none of the contacts in your invitation has answered', self.world.owc(newcomer, 'status'))
        self.world.owc(steady, 'peer', 'start')
        self.wait_for_neighbours(newcomer, {ids[steady]}, 90)
        self.wait_for_a_page(newcomer)

    def test_a_newer_invitation_connects_a_peer_that_keeps_everything(self):
        steady, inviter, newcomer, other = self.world.peers
        ids, ticket = self.start_network(steady, inviter)
        self.world.join(other, ticket)
        self.board([steady, inviter, other])
        self.stop(steady, inviter)
        self.world.join(newcomer, ticket)
        self.world.owc(newcomer, 'crawl', 'http://other.test/landing', '--limit', '1')
        self.world.owc(newcomer, 'view', 'save', '--description', 'Mine', 'mine', 'SELECT url FROM pages')
        before = self.status(newcomer)
        self.assertEqual(before['neighbours'], {})
        self.world.join(newcomer, self.world.owc(other, 'network', 'invite').strip())
        after = self.wait_for_neighbours(newcomer, {self.status(other)['peerId']}, 30)
        for unchanged in ('peerId', 'fleetId', 'networkId'):
            self.assertEqual(after[unchanged], before[unchanged])
        self.wait_for_a_page(newcomer, "SELECT count(*) FROM views.mine WHERE url LIKE '%other.test/landing'")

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
            self.wait_for_count(peer, PAGES, 1, timeout=30)
        ids = {peer: self.status(peer)['peerId'] for peer in (steady, inviter)}
        return ids, self.world.owc(inviter, 'network', 'invite').strip()

    def stop(self, *peers):
        with ThreadPoolExecutor() as pool:
            list(pool.map(lambda peer: self.world.owc(peer, 'peer', 'stop'), peers))

    def wait_for_a_page(self, peer, query=PAGES):
        started = time.monotonic()
        while True:
            code, answer = self.world.run_owc(peer, ['sql', query])
            if code == 0 and int(answer.splitlines()[1]) > 0:
                print(f'Found a page after {time.monotonic() - started:.1f} s')
                return
            self.assertLess(time.monotonic(), started + 30, answer)
            time.sleep(0.5)

    def status(self, peer):
        return json.loads(self.world.owc(peer, 'status', '--json'))['peer']

    def wait_for_neighbours(self, peer, expected, timeout):
        started = time.monotonic()
        while True:
            status = self.status(peer)
            if set(status['neighbours']) == expected:
                print(f'Connected after {time.monotonic() - started:.1f} s')
                return status
            self.assertLess(time.monotonic(), started + timeout, status['neighbours'])
            time.sleep(0.5)
