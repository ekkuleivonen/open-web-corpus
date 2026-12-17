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
        writer, returning, second, third, other = self.world.peers
        holders = [returning, second, third]
        self.world.owc(writer, 'network', 'create', '--yes', '--max-age-seconds', '8')
        ticket = self.world.owc(writer, 'network', 'invite').strip()
        for peer in self.world.peers[1:]:
            self.world.join(peer, ticket, '--no-start')
        self.world.owc(writer, 'peer', 'stop')
        ids = {p: json.loads(run('docker', 'exec', self.world.container(p), 'cat',
                                 f'{self.root}/network.json'))['peer'] for p in self.world.peers}
        pieces = {'big.test': {'writer': ids[writer], 'holders': [ids[p] for p in holders]}}
        pieces['status.test'] = {'writer': ids[writer], 'holders': [ids[third]]}
        pieces['other.test'] = {'writer': ids[writer], 'holders': [ids[second]]}
        for peer in self.world.peers:
            run('docker', 'exec', '-i', self.world.container(peer), 'tee', f'{self.root}/holders.json',
                input=json.dumps(pieces))
            self.world.owc(peer, 'peer', 'start')
        query = "SELECT count(*) FROM captures WHERE site='big.test'"
        with ThreadPoolExecutor(1) as pool:
            crawl = pool.submit(self.world.owc, writer, 'crawl', 'http://big.test/*', '--limit', '40')
            deadline = time.monotonic() + 30
            while int(self.world.owc(returning, 'sql', query).splitlines()[1]) == 0:
                self.assertLess(time.monotonic(), deadline)
                time.sleep(0.2)
            self.assertFalse(crawl.done())
            self.world.owc(returning, 'peer', 'stop')
            self.assertEqual(len(self.world.captured(crawl.result())), 40)
        self.world.owc(returning, 'peer', 'start')
        deadline = time.monotonic() + 45
        while True:
            expected = self.files(writer)
            if expected and not any('open-' in path for path in expected) and all(
                    self.files(p) == expected for p in holders):
                break
            self.assertLess(time.monotonic(), deadline, [self.files(p) for p in self.world.peers])
            time.sleep(0.5)
        for peer in [writer, *holders]:
            self.wait_for_count(peer, query, 40)
            self.assertEqual(json.loads(self.world.owc(peer, 'doctor', '--json'))['problems'], [])
        self.wait_for_count(other, query, 0)
        self.assertEqual(self.files(other), [])
        self.world.owc(writer, 'crawl', 'http://*.test/*', '--from',
                       'http://status.test/redirect/other-site', '--limit', '2')
        target = "FROM captures WHERE site='other.test' AND url='http://other.test/landing'"
        for peer in [writer, second]:
            self.wait_for_count(peer, 'SELECT count(*) ' + target, 1)
        question = 'SELECT url, capture_id ' + target
        self.assertEqual(self.world.owc(writer, 'sql', question).splitlines()[1:-1],
                         self.world.owc(second, 'sql', question).splitlines()[1:-1])
        for peer in [returning, third, other]:
            self.wait_for_count(peer, 'SELECT count(*) ' + target, 0)
