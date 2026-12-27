import json
import threading
import time

from testworld.tests.test_keep import RankedWorld
from testworld.world import CommandFailed, World, run


class DisplacedTables(RankedWorld):
    world = World(peers=0, open_peers=6, auto_start=False)
    strong = {'cpu_millicores': 4000, 'memory_bytes': 16 << 30, 'disk_bytes': 1 << 40}

    def offer(self, peer, limits):
        self.world.replace_file(peer, f'{self.root}/contribution.json', json.dumps(limits))

    def ask(self, peer, sql):
        started = time.monotonic()
        try:
            answer = json.loads(self.world.owc(peer, 'sql', sql, '--json'))
        except CommandFailed as error:
            return started, None, False, error.output
        return started, answer['rows'], answer['status']['complete'], answer['status']

    def wait_until_ready(self, peer):
        deadline = time.monotonic() + 90
        while any(row.get('notReady') for row in json.loads(self.world.owc(peer, 'board', '--json'))['board']):
            self.assertLess(time.monotonic(), deadline)
            time.sleep(0.5)

    def table_bytes(self, peer):
        printed = run('docker', 'exec', self.world.container(peer), 'sh', '-c',
                      f'find {self.root}/index/parsed -type f -printf "%s\\n" 2>/dev/null || true')
        return sum(map(int, printed.split()))

    def test_questions_miss_nothing_while_new_indexers_build_their_tables(self):
        ids = self.prepare(5)
        del self.world.test_settings['site_requests_per_second']
        for peer in ids:
            self.offer(peer, self.strong)
            self.world.owc(peer, 'peer', 'start')
        sites = ['big.test', 'other.test', 'formats.test', 'status.test', 'trap.test', 'feeds.test']
        first = self.ranking(self.world.peers[0], self.board(ids), sites, 'index')['big.test']
        old = [p for p in ids if ids[p] in first]
        new = [p for p in ids if p not in old]
        asker = old[0]
        for site in sites:
            pages = 1000 if site == 'big.test' else 5
            self.world.run_owc(asker, ['crawl', f'http://{site}/*', '--limit', str(pages)])
        self.wait_for_indexes(ids, sites)
        self.wait_until_ready(asker)
        every = 'SELECT site, count(*) AS n FROM captures GROUP BY site ORDER BY site'
        named = "SELECT count(*) AS n FROM captures WHERE site='big.test'"
        deadline = time.monotonic() + 60
        while True:
            before = {sql: self.ask(asker, sql) for sql in (every, named)}
            if all(reply[2] for reply in before.values()):
                break
            self.assertLess(time.monotonic(), deadline, before)
        expected = {sql: reply[1] for sql, reply in before.items()}
        self.assertEqual(len(expected[every]), len(sites))
        board = self.board(ids)
        for disk in (4 << 30, 1 << 30, 256 << 20, 64 << 20):
            small = self.strong | {'disk_bytes': disk}
            after = [row | {'storageOffered': (small if row['peerId'] in first else self.strong)['disk_bytes']} for row in board]
            then = self.ranking(asker, after, sites, 'index')
            staying = {id for group in then.values() for id in group} & set(first)
            if not staying:
                break
        self.assertFalse(staying, then)
        self.assertEqual(set(self.ranking(asker, board, ['big.test'], 'index')['big.test']), set(first))
        size = {peer: self.table_bytes(peer) for peer in ids}
        largest = sum(size.values())

        for peer in new:
            run('docker', 'update', '--cpus', '0.25', self.world.container(peer))
        changed = time.monotonic()
        for peer in ids:
            self.offer(peer, small if peer in old else self.strong)
        answers = {every: [], named: []}
        settled = None
        while settled is None or time.monotonic() < settled + 5:
            for sql, replies in answers.items():
                replies.append(self.ask(asker, sql))
            tables = {peer: self.table_bytes(peer) for peer in ids}
            largest = max(largest, sum(tables.values()))
            holding = [p for p in old if tables[p]]
            if settled is None and not holding and all(tables[p] for p in new):
                settled = time.monotonic()
            self.assertLess(time.monotonic(), changed + 120, (holding, tables))
        self.wait_for_indexes(ids, sites)
        report = {}
        for name, sql in (('everything', every), ('named', named)):
            replies = [(at - changed, rows, complete, 'moving data' in str(status)) for at, rows, complete, status in answers[sql]]
            wrong = [reply for reply in replies if reply[1] != expected[sql]]
            warned = [at for at, _, _, moving in replies if moving]
            during = [reply for reply in replies if warned and warned[0] <= reply[0] <= warned[-1]]
            report[name] = {'asked': len(replies), 'missing pages': len(wrong),
                            'wrongly complete': sum(reply[2] for reply in wrong),
                            'during the move': len(during), 'without the warning': sum(not reply[3] for reply in during)}
            self.assertGreater(warned[-1], settled - changed - 5)
            print(name, report[name], f'first warning after {warned[0]:.1f}s, last after {warned[-1]:.0f}s' if warned else None, flush=True)
        print(f'{len(sites)} sites. Tables {sum(size.values()) >> 10} KiB before, {largest >> 10} KiB at most, '
              f'{sum(tables.values()) >> 10} KiB after. Let go after {settled - changed:.0f}s', flush=True)
        for name, counts in report.items():
            self.assertGreater(counts['during the move'], 0)
            self.assertEqual((counts['missing pages'], counts['wrongly complete'], counts['without the warning']), (0, 0, 0), (name, answers))

    def test_a_site_crawled_again_grows_and_search_shows_only_the_newest_pages(self):
        ids = self.prepare(3)
        del self.world.test_settings['site_requests_per_second']
        self.world.test_settings['segment_archive_bytes'] = 400_000
        for peer in ids:
            self.offer(peer, self.strong)
            self.world.owc(peer, 'peer', 'start')
        asker = self.world.peers[0]
        self.board(ids)
        pages, times = 250, 4

        def collect():
            for _ in range(times):
                self.world.run_owc(asker, ['crawl', 'http://big.test/*', '--limit', str(pages)])
                time.sleep(40)

        crawl = threading.Thread(target=collect)
        crawl.start()
        counts = 'SELECT count(*) AS n, count(DISTINCT capture_id) AS different FROM captures'
        questions = {'everything': counts, 'named': f"{counts} WHERE site='big.test'",
                     'pages': 'SELECT count(*) AS n, count(DISTINCT url) AS different FROM pages',
                     'search': "SELECT count(*) AS n, count(DISTINCT url) AS different FROM search('big')"}
        answers = {name: [] for name in questions}
        whole = {'everything': pages * times, 'named': pages * times}
        segments, settled = 0, False
        deadline = time.monotonic() + 300
        while not settled and time.monotonic() < deadline:
            for name, sql in questions.items():
                _, rows, complete, status = self.ask(asker, sql)
                if rows:
                    answers[name].append((rows[0]['n'], rows[0]['different'], complete))
                if rows and name == 'named':
                    segments = max(segments, len(status['holders']))
            settled = not crawl.is_alive() and segments >= 3 and all(
                answers[name] and answers[name][-1] == (whole[name], whole[name], True) for name in whole)
            settled = settled and answers['pages'][-1] == answers['search'][-1]
        crawl.join()
        for name, replies in answers.items():
            twice = [reply for reply in replies if reply[0] != reply[1]]
            print(name, {'asked': len(replies), 'counted twice': len(twice), 'wrongly complete': sum(reply[2] for reply in twice)}, flush=True)
        print(f'{segments} segments', flush=True)
        for name, replies in answers.items():
            self.assertGreater(len(replies), 5)
            twice = [reply for reply in replies if reply[0] != reply[1]]
            self.assertEqual([reply for reply in twice if reply[2] or name != 'search'], [], name)
        self.assertTrue(settled, (segments, {name: replies[-1] for name, replies in answers.items()}))
