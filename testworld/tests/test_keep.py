import json
import time
from concurrent.futures import ThreadPoolExecutor

from testworld.world import World, WorldTest, run


class FollowingAnArchive(WorldTest):
    world = World(peers=0, open_peers=5, auto_start=False)
    root = '/root/.local/share/owc/peer'

    def files(self, peer):
        return sorted(run('docker', 'exec', self.world.container(peer), 'find', self.root,
                          '-name', '*.warc.gz', '-printf', '%P\n').splitlines())

    def test_only_the_holders_follow_and_a_returning_holder_finishes_the_same_files(self):
        asker, returning, second, third, other = self.world.peers
        holders = [second, third, returning]
        self.world.owc(asker, 'network', 'create', '--yes', '--max-age-seconds', '8')
        ticket = self.world.owc(asker, 'network', 'invite').strip()
        for peer in self.world.peers[1:]:
            self.world.join(peer, ticket, '--no-start')
        self.world.owc(asker, 'peer', 'stop')
        ids = {p: json.loads(run('docker', 'exec', self.world.container(p), 'cat',
                                 f'{self.root}/network.json'))['peer'] for p in self.world.peers}
        pieces = {'big.test': [ids[p] for p in holders],
                  'status.test': [ids[p] for p in [returning, third, other]],
                  'other.test': [ids[p] for p in [second, returning, other]]}
        for peer in self.world.peers:
            run('docker', 'exec', '-i', self.world.container(peer), 'tee', f'{self.root}/holders.json',
                input=json.dumps(pieces))
            self.world.owc(peer, 'peer', 'start')
        query = "SELECT count(*) FROM captures WHERE site='big.test'"
        with ThreadPoolExecutor(1) as pool:
            crawl = pool.submit(self.world.owc, asker, 'crawl', 'http://big.test/*', '--limit', '40')
            deadline = time.monotonic() + 30
            while int(self.world.owc(returning, 'sql', query).splitlines()[1]) == 0:
                self.assertLess(time.monotonic(), deadline)
                time.sleep(0.2)
            self.assertFalse(crawl.done())
            shared = self.world.owc(returning, 'crawl', 'http://big.test/*', '--limit', '1')
            self.assertEqual(len(self.world.captured(shared)), 1)
            self.world.owc(returning, 'peer', 'stop')
            self.assertEqual(len(self.world.captured(crawl.result())), 40)
        deadline = time.monotonic() + 45
        while True:
            expected = self.files(second)
            if expected and not any('open-' in path for path in expected) and all(
                    self.files(p) == expected for p in [second, third]):
                break
            self.assertLess(time.monotonic(), deadline, [self.files(p) for p in self.world.peers])
            time.sleep(0.5)
        self.assertEqual(len(self.world.requests()), 40)
        self.wait_for_count(asker, query, 0)
        self.world.owc(returning, 'peer', 'start')
        deadline = time.monotonic() + 45
        while self.files(asker) or any(self.files(p) != expected for p in holders):
            self.assertLess(time.monotonic(), deadline, [self.files(p) for p in self.world.peers])
            time.sleep(0.5)
        for peer in self.world.peers:
            self.wait_for_count(peer, query, 40 if peer in holders else 0)
            self.assertEqual(json.loads(self.world.owc(peer, 'doctor', '--json'))['problems'], [])
        self.assertEqual(self.files(other), [])
        cross = self.world.owc(asker, 'crawl', 'http://*.test/*', '--from',
                               'http://status.test/redirect/other-site', '--limit', '2')
        self.assertEqual(self.world.captured(cross), {'http://status.test/redirect/other-site',
                                                      'http://other.test/landing'})
        deadline = time.monotonic() + 45
        while self.files(asker):
            self.assertLess(time.monotonic(), deadline, [self.files(p) for p in self.world.peers])
            time.sleep(0.5)
        for site in ['status.test', 'other.test']:
            question = f"SELECT url, capture_id FROM captures WHERE site='{site}'"
            answers = set()
            for peer in self.world.peers:
                count = int(ids[peer] in pieces[site])
                self.wait_for_count(peer, f"SELECT count(*) FROM captures WHERE site='{site}'", count)
                if count:
                    answers.add(self.world.owc(peer, 'sql', question).splitlines()[1])
            self.assertEqual(len(answers), 1)
        for peer in self.world.peers:
            self.assertEqual(len(self.files(peer)), sum(ids[peer] in group for group in pieces.values())
                             + (len(expected) - 1 if peer in holders else 0))
            self.assertEqual(json.loads(self.world.owc(peer, 'doctor', '--json'))['problems'], [])
