import json
import time

from testworld.tests.test_keep import RankedWorld
from testworld.world import World, run


HASHES = '''
import hashlib, pathlib, sys

for path in pathlib.Path(sys.argv[1]).glob('archive/*/*.warc.gz'):
    print(path, hashlib.sha256(path.read_bytes()).hexdigest())
'''

DAMAGE = '''
import pathlib, sys

for path in pathlib.Path(sys.argv[1]).glob('archive/*/*.warc.gz'):
    with path.open('r+b') as file:
        file.seek(20)
        byte = file.read(1)[0]
        file.seek(20)
        file.write(bytes([byte ^ 1]))
'''


class DamagedChunks(RankedWorld):
    world = World(peers=0, open_peers=4, auto_start=False)

    def python(self, peer, script):
        return run('docker', 'exec', '-i', self.world.container(peer), 'python3', '-', self.root, input=script)

    def hashes(self, peer):
        return dict(line.split() for line in self.python(peer, HASHES).splitlines())

    def wait_until(self, reached, what):
        deadline = time.monotonic() + 90
        while not reached():
            self.assertLess(time.monotonic(), deadline, what())
            time.sleep(0.3)

    def chunks(self, peer):
        return json.loads(self.world.owc(peer, 'status', '--json'))['peer']['chunks'] or {}

    def damage_all_copies(self, peers, good):
        def nobody_has_them():
            for peer in peers:
                if self.hashes(peer) == good:
                    self.python(peer, DAMAGE)
            return all(self.chunks(peer).get('unavailable') == len(good) for peer in peers)
        self.wait_until(nobody_has_them, lambda: [self.chunks(peer) for peer in peers])

    def wait_until_good(self, peers, good):
        self.wait_until(lambda: all(self.hashes(p) == good for p in peers),
                        lambda: [(self.hashes(p), self.chunks(p)) for p in peers])

    def test_damaged_chunks_are_replaced_and_no_good_copy_is_deleted_before_that(self):
        ids = self.prepare(5)
        del self.world.test_settings['site_requests_per_second']
        self.world.test_settings['chunk_check_seconds'] = 10
        for peer in ids:
            self.world.owc(peer, 'peer', 'start')
        peers = {id: peer for peer, id in ids.items()}
        order = self.ranking(self.world.peers[0], self.board(ids), ['big.test'])['big.test']
        first, second, third = [peers[id] for id in order]
        fourth, = [p for p in ids if ids[p] not in order]
        self.world.owc(fourth, 'crawl', 'http://big.test/*', '--limit', '20')
        self.wait_until(lambda: self.files(first) and not any('open-' in f for f in self.files(first))
                        and self.hashes(first) == self.hashes(second) == self.hashes(third),
                        lambda: [self.files(p) for p in ids])
        good = self.hashes(first)

        self.python(second, DAMAGE)
        self.wait_until_good([second], good)
        self.wait_until(lambda: self.chunks(second).get('repaired') == len(good), lambda: self.chunks(second))
        self.assertIn(' found, ', self.world.owc(second, 'status'))

        self.world.kill_peer(first)
        self.python(second, DAMAGE)
        self.wait_until_good([second], good)

        self.damage_all_copies([second, third], good)
        damaged = self.hashes(second)
        self.assertNotEqual(damaged, good)
        self.assertIn('not repaired yet', self.world.owc(second, 'status'))
        self.world.owc(first, 'peer', 'start')
        self.wait_until_good([second, third], good)

        for peer in [first, second]:
            self.world.owc(peer, 'peer', 'stop')
            self.python(peer, DAMAGE)
        self.world.replace_file(third, f'{self.root}/contribution.json', json.dumps({'disk_bytes': 1}))
        for peer in [first, second]:
            self.world.owc(peer, 'peer', 'start')

        def let_go():
            kept = self.hashes(third)
            others = [self.hashes(p) for p in [first, second, fourth]]
            if kept != good:
                self.assertEqual(kept, {})
                self.assertEqual(others, [good] * 3)
            return kept == {}

        self.wait_until(let_go, lambda: [(self.hashes(p), self.chunks(p)) for p in ids])
        self.wait_for_count(fourth, "SELECT count(*) FROM captures WHERE site='big.test'", 20, timeout=30)

        for peer in [first, third, fourth]:
            self.world.kill_peer(peer)
        self.damage_all_copies([second], good)
        self.assertEqual(self.hashes(second), damaged)
        code, report = self.world.run_owc(second, ['doctor'])
        self.assertNotEqual(code, 0, report)
        self.assertIn('check your backup', report)
