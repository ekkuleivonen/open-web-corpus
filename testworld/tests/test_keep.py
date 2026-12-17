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

    def has_tables(self, peer, site):
        return bool(run('docker', 'exec', self.world.container(peer), 'find', self.root,
                        '-path', f'*/parts/-{site}/*', '-type', 'f', '-print', '-quit').strip())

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
        pieces = {'big.test': [ids[p] for p in holders],
                  'status.test': [ids[p] for p in [returning, third, other]],
                  'other.test': [ids[p] for p in [returning, second, other]]}
        for peer in self.world.peers:
            run('docker', 'exec', '-i', self.world.container(peer), 'tee', f'{self.root}/holders.json',
                input=json.dumps(pieces))
            self.world.owc(peer, 'peer', 'start')
        query = "SELECT count(*) FROM captures WHERE site='big.test'"
        join = ("SELECT count(*) FROM captures c JOIN dom d USING(capture_id) "
                "JOIN documents t USING(capture_id) WHERE c.site='big.test' AND d.name='h1'")
        with ThreadPoolExecutor(1) as pool:
            crawl = pool.submit(self.world.owc, writer, 'crawl', 'http://big.test/*', '--limit', '40')
            deadline = time.monotonic() + 30
            while not self.files(returning):
                self.assertLess(time.monotonic(), deadline)
                time.sleep(0.2)
            for sql in [query, join]:
                while True:
                    code, answer = self.world.run_owc(other, ['sql', sql])
                    if code == 0 and int(answer.splitlines()[1]) > 0:
                        break
                    self.assertLess(time.monotonic(), deadline, answer)
                    time.sleep(0.2)
                self.assertIn('1 of 1 peers answered', answer)
                self.assertIn('Coverage:', answer)
            self.assertFalse(crawl.done())
            code, reason = self.world.run_owc(returning, ['crawl', 'http://big.test/*', '--limit', '1'])
            self.assertNotEqual(code, 0, reason)
            self.assertIn('another peer is collecting big.test', reason)
            self.assertFalse(any(e.get('what') == 'fetch' for e in self.world.events_on(returning)))
            self.world.owc(returning, 'peer', 'stop')
            self.assertEqual(len(self.world.captured(crawl.result())), 40)
        deadline = time.monotonic() + 45
        while True:
            expected = self.files(writer)
            if expected and not any('open-' in path for path in expected) and all(
                    self.files(p) == expected for p in [second, third]):
                break
            self.assertLess(time.monotonic(), deadline, [self.files(p) for p in self.world.peers])
            time.sleep(0.5)
        self.wait_for_count(writer, query, 40)
        self.wait_for_count(other, query, 40)
        self.wait_for_count(other, join, 40)
        self.world.owc(returning, 'peer', 'start')
        deadline = time.monotonic() + 45
        while self.files(writer) or any(self.files(p) != expected for p in holders):
            self.assertLess(time.monotonic(), deadline, [self.files(p) for p in self.world.peers])
            time.sleep(0.5)
        for peer in self.world.peers:
            self.wait_for_count(peer, query, 40)
            self.assertEqual(self.has_tables(peer, 'big.test'), peer in holders)
            self.assertEqual(json.loads(self.world.owc(peer, 'doctor', '--json'))['problems'], [])
        self.assertEqual(self.files(other), [])
        self.world.owc(writer, 'crawl', 'http://*.test/*', '--from',
                       'http://status.test/redirect/other-site', '--limit', '2')
        deadline = time.monotonic() + 45
        while self.files(writer):
            self.assertLess(time.monotonic(), deadline, [self.files(p) for p in self.world.peers])
            time.sleep(0.5)
        for site in ['status.test', 'other.test']:
            question = f"SELECT url, capture_id FROM captures WHERE site='{site}'"
            answers = set()
            for peer in self.world.peers:
                self.assertEqual(self.has_tables(peer, site), ids[peer] in pieces[site])
                self.wait_for_count(peer, f"SELECT count(*) FROM captures WHERE site='{site}'", 1)
                answers.add(self.world.owc(peer, 'sql', question).splitlines()[1])
            self.assertEqual(len(answers), 1)
        for peer in self.world.peers:
            self.assertEqual(len(self.files(peer)), sum(ids[peer] in group for group in pieces.values())
                             + (len(expected) - 1 if peer in holders else 0))
            self.assertEqual(json.loads(self.world.owc(peer, 'doctor', '--json'))['problems'], [])
        self.wait_for_count(writer, "SELECT count(*) FROM captures WHERE site IN ('status.test', 'other.test')", 2)
        for peer in holders:
            self.world.owc(peer, 'peer', 'stop')
        code, answer = self.world.run_owc(other, ['sql', query])
        self.assertNotEqual(code, 0, answer)
        self.assertIn('0 of 1 peers answered', answer)
        self.assertNotIn('\n40\n', answer)
