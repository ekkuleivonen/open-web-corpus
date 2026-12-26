import json
import re
import threading
import time
from collections import Counter

from testworld.tests.test_keep import RankedWorld
from testworld.world import World

SITES = ['big.test', 'status.test', 'other.test']
QUERY = 'SELECT count(*) FROM captures'


class SteppedWorld(RankedWorld):
    def start(self, peer, days):
        self.world.test_settings['uptime_days'] = days
        self.world.owc(peer, 'peer', 'start')

    def restart(self, peer, days):
        self.world.owc(peer, 'peer', 'stop')
        self.start(peer, days)

    def until(self, ready, seconds=90):
        deadline = time.monotonic() + seconds
        while not (result := ready()):
            self.assertLess(time.monotonic(), deadline)
            time.sleep(0.3)
        return result

    def planned(self, ids, steps):
        def ready():
            board = json.loads(self.world.owc(self.asker, 'board', '--json'))['board']
            rows = {row['peerId']: row for row in board}
            return (all(ids[p] in rows and rows[ids[p]]['reliabilityStep'] == step for p, step in steps.items())
                    and all(row['totalStep'] is not None for row in board) and board)

        return self.until(ready)

    def held(self, ids):
        def ready():
            files = {p: self.files(p) for p in ids}
            return not any('open-' in name for group in files.values() for name in group) and files

        return self.until(ready)

    def copies(self, ids):
        return Counter(name for p in ids for name in self.files(p))


class ReliablePeers(SteppedWorld):
    world = World(peers=0, open_peers=5, auto_start=False)

    def test_a_peer_that_proves_itself_takes_over_and_three_bad_days_move_nothing(self):
        ids = self.prepare(3, stay_up=40)
        *others, server = ids
        self.asker = others[0]
        for peer in others:
            self.start(peer, [16] * 30)
        self.start(server, [8] * 30)
        self.board(ids)
        steps = dict.fromkeys(others, 2)
        self.planned(ids, steps | {server: 1})
        self.world.owc(self.asker, 'crawl', 'http://big.test/*', '--limit', '10')
        self.world.owc(self.asker, 'crawl', 'http://*.test/*', '--from',
                       'http://status.test/redirect/other-site', '--limit', '2')
        self.wait_for_count(self.asker, QUERY, 12, timeout=30)
        files = self.held(ids)
        self.assertEqual(self.files(server, inputs=True), [])
        everything = {name for group in files.values() for name in group}

        self.restart(server, [24] * 30)
        answers, stop = [], threading.Event()

        def ask():
            while not stop.is_set():
                answers.append(self.world.run_owc(self.asker, ['sql', QUERY]))

        asking = threading.Thread(target=ask)
        asking.start()
        try:
            board = self.planned(ids, steps | {server: 3})
            for job in ('archive', 'index'):
                ranking = self.ranking(self.asker, board, SITES, job)
                self.assertEqual({group[0] for group in ranking.values()}, {ids[server]})
            archives = self.ranking(self.asker, board, SITES)
            self.until(lambda: self.copies(ids) == dict.fromkeys(everything, 3))
            self.assertEqual(set(self.files(server)), everything)
            self.wait_for_indexes(ids, SITES)
        finally:
            stop.set()
            asking.join()
        self.assertGreater(len(answers), 5)
        for code, answer in answers:
            self.assertEqual(code, 0, answer)
            self.assertEqual(int(answer.splitlines()[1]), 12, answer)
        files = self.held(ids)

        self.restart(server, [24] * 27 + [0] * 3)
        started = time.monotonic()
        while time.monotonic() - started < 25:
            board = self.planned(ids, steps | {server: 3})
            self.assertEqual(self.ranking(self.asker, board, SITES), archives)
            time.sleep(1)
        self.assertEqual({p: self.files(p) for p in ids}, files)

        self.restart(server, [24] * 25 + [0] * 5)
        self.planned(ids, steps | {server: 1})
        self.until(lambda: not self.files(server, inputs=True))
        self.wait_for_count(self.asker, QUERY, 12, timeout=30)
        answer = self.world.owc(self.asker, 'sql', QUERY)
        self.assertTrue(re.search(r'(\d) of \1 peers answered', answer), answer)
