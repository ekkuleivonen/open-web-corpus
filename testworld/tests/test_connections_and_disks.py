import json
import time
from collections import Counter

from testworld.tests.test_keep import RankedWorld
from testworld.world import World, run

SITES = [f'site-{i}.test' for i in range(12)]
KEYS = [f'key-{i}.test' for i in range(4000)]
QUERY = 'SELECT count(*) FROM captures'


class ConnectionsAndDisks(RankedWorld):
    world = World(peers=0, open_peers=5, auto_start=False)

    def start(self, peer, **facts):
        self.world.test_settings = self.settings | facts
        self.world.owc(peer, 'peer', 'start')

    def until(self, ready, seconds=90):
        deadline = time.monotonic() + seconds
        while not (result := ready()):
            self.assertLess(time.monotonic(), deadline)
            time.sleep(0.3)
        return result

    def begin(self, facts):
        self.ids = self.prepare(3, stay_up=40)
        self.settings = self.world.test_settings | {'uptime_days': [24] * 30}
        offer = {'cpu_millicores': 20, 'memory_bytes': 2 << 30, 'disk_bytes': 8 << 30}
        for peer in self.ids:
            self.world.replace_file(peer, f'{self.root}/contribution.json', json.dumps(offer))
        for peer, fact in zip(self.ids, facts):
            if not fact:
                run('docker', 'exec', self.world.container(peer), 'sh', '-c',
                    f'mkdir -p {self.root}/archive/20000 && cd {self.root}/archive/20000 && '
                    'head -c 1100M /dev/urandom > .old && touch -d "2 days ago" .old')
            self.start(peer, **fact)
        self.asker = next(iter(self.ids))
        self.board(self.ids)
        self.board_with(lambda row: row['reliabilityStep'] == 3 and row['totalStep'] is not None)
        for site in SITES:
            self.world.owc(self.asker, 'crawl', f'http://{site}/*', '--limit', '1')
        self.wait_for_count(self.asker, QUERY, len(SITES), timeout=60)
        self.wait_for_indexes(self.ids, SITES)
        return self.settled()

    def board_with(self, wanted):
        def ready():
            board = json.loads(self.world.owc(self.asker, 'board', '--json'))['board']
            return len(board) == len(self.ids) and all(map(wanted, board)) and board

        return self.until(ready)

    def settled(self):
        archives = self.ranking(self.asker, self.board(self.ids), SITES)

        def ready():
            files = {peer: self.files(peer) for peer in self.ids}
            if any('open-' in name for group in files.values() for name in group):
                return None
            copies = Counter(name for group in files.values() for name in group)
            named = Counter(peer for group in archives.values() for peer in group)
            right = all(len(files[peer]) == named[id] for peer, id in self.ids.items())
            return set(copies.values()) == {3} and right and files

        return self.until(ready)

    def shares(self, job, first=False):
        ranking = self.ranking(self.asker, self.board(self.ids), KEYS, job)
        named = Counter(peer for group in ranking.values() for peer in (group[:1] if first else group))
        return {peer: named[id] for peer, id in self.ids.items()}

    def rankings(self):
        board = self.board(self.ids)
        return [self.ranking(self.asker, board, KEYS, job) for job in ('archive', 'index', 'dispatch', 'fetch')]

    def nothing_moves(self, seconds, rankings, files):
        started = time.monotonic()
        while time.monotonic() - started < seconds:
            self.assertEqual(self.rankings(), rankings)
            time.sleep(1)
        self.assertEqual({peer: self.files(peer) for peer in self.ids}, files)

    def test_a_direct_peer_gets_more_than_a_relayed_one_and_a_restart_moves_nothing(self):
        files = self.begin([{'connection': 'mixed'}] * 3 + [{'connection': 'direct'}, {'connection': 'relayed'}])
        *_, direct, relayed = self.ids
        rows = {row['peerId']: row for row in self.board(self.ids)}
        self.assertEqual([rows[self.ids[peer]]['connection'] for peer in (direct, relayed)], ['direct', 'relayed'])
        for job in ('archive', 'index', 'dispatch', 'fetch'):
            shares = self.shares(job, job in ('dispatch', 'fetch'))
            self.assertGreater(shares[direct], shares[relayed], job)
            self.assertGreater(shares[relayed], shares[direct] // 2, job)
        self.assertTrue(files[relayed])
        rankings = self.rankings()
        for peer, connection in ((direct, 'direct'), (relayed, 'relayed')):
            self.world.owc(peer, 'peer', 'stop')
            self.start(peer, connection=connection)
            self.nothing_moves(12, rankings, files)

    def level(self, peer):
        printed = run('docker', 'exec', self.world.container(peer), 'sh', '-c',
                      f'cat {self.root}/disk-level.json 2>/dev/null || true')
        return json.loads(printed or 'null')

    def measured(self, peer):
        return int(run('docker', 'exec', self.world.container(peer), 'sh', '-c',
                       f'cat {self.root}/logs/* | grep -c "tested the disk" || true'))

    def test_a_slow_disk_gets_fewer_tables_and_a_test_on_a_busy_computer_moves_nothing(self):
        self.begin([{'slow_disk': False}] * 3 + [{}, {'slow_disk': True}])
        *_, fast, slow = self.ids
        self.assertIn('~ slow disk', self.world.owc(self.asker, 'board'))
        tables, archive = self.shares('index'), self.shares('archive')
        self.assertGreater(tables[fast], 4 * tables[slow])
        self.assertGreater(archive[slow], archive[fast])

        self.until(lambda: self.measured(fast) == 1, 120)
        level = self.level(fast)
        self.assertIs(level['slow'], False)
        self.board_with(lambda row: row['slowDisk'] is (row['peerId'] == self.ids[slow]))
        files, rankings = self.settled(), self.rankings()

        self.world.owc(fast, 'peer', 'stop')
        self.world.replace_file(fast, f'{self.root}/disk-level.json',
                                json.dumps(level | {'tested': level['tested'] - 30}))
        run('docker', 'exec', '--detach', self.world.container(fast), 'timeout', '100', 'sh', '-c',
            'while :; do dd if=/dev/zero of=/root/busy bs=1M count=500 conv=fsync; done')
        self.start(fast)
        self.until(lambda: self.measured(fast) == 2, 120)
        self.assertEqual({**self.level(fast), 'disagreed': 0}, level)
        self.nothing_moves(12, rankings, files)
