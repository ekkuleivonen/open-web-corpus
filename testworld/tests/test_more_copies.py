import json
import time
from concurrent.futures import ThreadPoolExecutor

from testworld.tests.test_reliable_peers import QUERY, SITES, SteppedWorld
from testworld.world import World

BY_SITE = 'SELECT site, count(*) AS n FROM captures GROUP BY site ORDER BY site'
NAMED = "SELECT count(*) AS n FROM captures WHERE site='big.test'"
WORDS = "SELECT count(*) AS n FROM pages WHERE site='big.test'"


class MoreCopies(SteppedWorld):
    world = World(peers=0, open_peers=8, auto_start=False)

    def ask(self, peer, sql):
        answer = json.loads(self.world.owc(peer, 'sql', sql, '--json'))
        return answer['rows'], answer['status']

    def ask_all(self, peers):
        asked = [(peer, sql) for peer in peers for sql in (BY_SITE, NAMED, WORDS)]
        with ThreadPoolExecutor(3) as pool:
            return list(zip(asked, pool.map(lambda one: self.ask(*one), asked)))

    def test_six_copies_answer_with_three_peers_off_and_fall_to_three_when_reliable_peers_join(self):
        ids = self.prepare(3)
        *laptops, first, second = ids
        self.asker = laptops[0]
        for peer in laptops:
            self.start(peer, [8] * 30)
        joined = {peer: ids[peer] for peer in laptops}
        self.board(joined)
        self.world.owc(self.asker, 'crawl', 'http://big.test/*', '--limit', '10')
        self.world.owc(self.asker, 'crawl', 'http://*.test/*', '--from',
                       'http://status.test/redirect/other-site', '--limit', '2')
        self.wait_for_count(self.asker, QUERY, 12, timeout=30)
        board = self.planned(joined, dict.fromkeys(laptops, 1))
        for job in ('archive', 'index'):
            named = self.ranking(self.asker, board, SITES, job)
            self.assertEqual({len(group) for group in named.values()}, {6})
        files = self.held(joined)
        everything = {name for group in files.values() for name in group}
        self.until(lambda: self.copies(joined) == dict.fromkeys(everything, 6))
        self.wait_for_indexes(joined, SITES)
        expected = {sql: self.ask(self.asker, sql)[0] for sql in (BY_SITE, NAMED, WORDS)}
        self.assertEqual(expected[NAMED], [{'n': 10}])

        for peer in laptops[3:]:
            self.world.owc(peer, 'peer', 'stop')
        for turn in range(2):
            for (peer, sql), (rows, status) in self.ask_all(laptops[:3]):
                self.assertEqual(rows, expected[sql], (peer, sql, status))
                self.assertEqual(status['missing'], [])
                if turn and peer == self.asker:
                    print(sql, status['text'], 'complete' if status['complete'] else 'incomplete', flush=True)

        for peer in laptops[3:]:
            self.start(peer, [8] * 30)
        for peer in (first, second):
            self.start(peer, [24] * 30)
        started = time.monotonic()
        fewest = 6
        while True:
            copies = {name: count for name, count in self.copies(ids).items() if 'open-' not in name}
            self.assertEqual(set(copies), everything)
            fewest = min(fewest, *copies.values())
            self.assertGreaterEqual(fewest, 3, copies)
            for (peer, sql), (rows, status) in self.ask_all([self.asker]):
                self.assertEqual(rows, expected[sql], (sql, status))
            if copies == dict.fromkeys(everything, 3):
                break
            self.assertLess(time.monotonic(), started + 120, copies)
        for peer in (first, second):
            self.assertEqual(set(self.files(peer)), everything)
        board = self.planned(ids, dict.fromkeys(laptops, 1) | {first: 3, second: 3})
        for job in ('archive', 'index'):
            named = self.ranking(self.asker, board, SITES, job)
            self.assertEqual({len(group) for group in named.values()}, {3})
        self.wait_for_indexes(ids, SITES)
        print(f'Three copies {time.monotonic() - started:.0f}s after two reliable peers joined, never fewer than {fewest}', flush=True)
