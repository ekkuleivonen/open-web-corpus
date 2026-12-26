import json
import time
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime

from testworld.world import World, WorldTest, run


ARCHIVE_FILES = '''
import pathlib, re, sys, zlib

root = pathlib.Path(sys.argv[1])
for path in root.rglob('*.warc.gz'):
    try:
        with path.open('rb') as file:
            packed = file.read(1 << 20)
    except FileNotFoundError:
        continue
    text = b''
    while packed and b'WARC-Target-URI' not in text:
        member = zlib.decompressobj(31)
        text += member.decompress(packed, 1 << 20)
        packed = member.unused_data
    host = re.search(rb'WARC-Target-URI: <?https?://([^/:>\\s]+)', text)
    site = '.'.join(host[1].decode().split('.')[-2:]) if host else None
    kind = 'input' if site and any(root.glob(f'parts/-{site}*/*/transient')) else 'original'
    print(kind, path.relative_to(root))
'''


class RankedWorld(WorldTest):
    root = '/root/.local/share/owc/peer'

    def prepare(self, age, stay_up=None, first_fleet=()):
        first = self.world.peers[0]
        self.world.test_settings = {'max_age_seconds': age, 'site_requests_per_second': 1, 'uptime_days': [24] * 30}
        if stay_up:
            self.world.test_settings['report_stay_up_seconds'] = stay_up
        self.world.owc(first, 'network', 'create', '--yes')
        ticket = self.world.owc(first, 'network', 'invite').strip()
        if first_fleet:
            self.world.owc(first, 'fleet', 'invite', '/tmp/fleet.invitation')
            private = run('docker', 'exec', self.world.container(first), 'cat', '/tmp/fleet.invitation').strip()
        for peer in self.world.peers[1:]:
            self.world.join(peer, private if peer in first_fleet else ticket, '--no-start')
        self.world.owc(first, 'peer', 'stop')
        ids = {}
        for peer in self.world.peers:
            container = self.world.container(peer)
            self.world.replace_file(peer, f'{self.root}/contribution.json', json.dumps({'cpu_millicores': 20, 'memory_bytes': 2 << 30, 'disk_bytes': 1 << 30}))
            ids[peer] = json.loads(run('docker', 'exec', container, 'cat', f'{self.root}/network.json'))['peer']
        return ids

    def predict(self, sites, age=8, stay_up=None, first_fleet=()):
        ids = self.prepare(age, stay_up, first_fleet)
        for peer in ids:
            self.world.owc(peer, 'peer', 'start')
        return ids, self.ranking(self.world.peers[0], self.board(ids), sites)

    def has_tables(self, peer, site):
        return bool(run('docker', 'exec', self.world.container(peer), 'find', self.root,
                        '-path', f'*/index/parsed/-{site}/*', '-type', 'f', '-print', '-quit').strip())

    def wait_for_indexes(self, ids, sites):
        indexes = self.ranking(next(iter(ids)), self.board(ids), sites, 'index')
        deadline = time.monotonic() + 60
        while True:
            tables = {peer: run('docker', 'exec', self.world.container(peer), 'find', self.root,
                                '-path', '*/index/parsed/*', '-type', 'f', '-print') for peer in ids}
            wrong = [(peer, site) for peer in ids for site in sites
                     if (f'/index/parsed/-{site}/' in tables[peer]) != (ids[peer] in indexes[site])]
            if not wrong:
                return indexes
            self.assertLess(time.monotonic(), deadline, wrong)
            time.sleep(0.5)

    def files(self, peer, inputs=False):
        listed = run('docker', 'exec', '-i', self.world.container(peer), 'python3', '-', self.root, input=ARCHIVE_FILES)
        files = [line.split() for line in listed.splitlines()]
        return sorted(name for kind, name in files if inputs or kind == 'original')


class FollowingAnArchive(RankedWorld):
    world = World(peers=0, open_peers=5, auto_start=False)

    def askers(self, ids, holders):
        others = [p for p in ids if p not in holders]
        deadline = time.monotonic() + 30
        while True:
            neighbours = json.loads(self.world.owc(holders[0], 'status', '--json'))['peer']['neighbours']
            for peer in others:
                if ids[peer] in neighbours:
                    return peer, next(p for p in others if p != peer)
            self.assertLess(time.monotonic(), deadline, neighbours)
            time.sleep(0.2)

    def test_the_next_dispatcher_collects_after_a_stop_with_an_open_archive(self):
        ids, segments = self.predict(['big.test'], age=20, stay_up=24)
        peers = {id: peer for peer, id in ids.items()}
        first = self.world.peers[0]
        board = json.loads(self.world.owc(first, 'board', '--json'))['board']
        dispatch = self.ranking(first, board, ['big.test'], 'dispatch')['big.test']
        dispatcher = peers[dispatch[0]]
        holders = [peers[id] for id in segments['big.test'] if peers[id] != dispatcher]
        asker = next(p for p in ids if p not in holders and p != dispatcher)
        after = self.ranking(asker, [row for row in board if row['peerId'] != ids[dispatcher]], ['big.test'])
        query = "SELECT count(*), count(DISTINCT capture_id) FROM captures WHERE site='big.test'"
        with ThreadPoolExecutor(1) as pool:
            crawl = pool.submit(self.world.run_owc, asker, ['crawl', 'http://big.test/*', '--limit', '40'])
            deadline = time.monotonic() + 150
            def checkpoint():
                return int(run('docker', 'exec', self.world.container(peers[dispatch[1]]), 'python3', '-c', '''
import json, pathlib, sys
print(max((json.loads(p.read_text())['checkpoint']['matched'] for p in pathlib.Path(sys.argv[1]).glob('*.v1.json')), default=0))
''', f'{self.root}/dispatch'))

            while checkpoint() < 3 or not all(
                    any('open-' in f for f in self.files(p)) for p in holders):
                self.assertLess(time.monotonic(), deadline)
                time.sleep(0.1)
            self.assertFalse(crawl.done())
            self.world.kill_peer(dispatcher)
            holders = [peers[id] for id in after['big.test']]
            code, result = crawl.result(timeout=90)
            self.assertEqual(code, 0, result)
            self.assertIn('waiting for a dispatcher', result)
            self.assertIn('40 pages captured', result)
        deadline = time.monotonic() + 120
        while True:
            files = [self.files(p) for p in holders]
            if (len(self.world.requests()) >= 40 and files[0] and files[0] == files[1] == files[2]
                    and all('open-' not in f for f in files[0])):
                break
            self.assertLess(time.monotonic(), deadline, files)
            time.sleep(0.2)
        self.wait_for_indexes({p: ids[p] for p in ids if p != dispatcher}, ['big.test'])
        for peer in holders:
            answer = self.world.owc(peer, 'sql', query)
            count, distinct = map(int, answer.splitlines()[1].split())
            self.assertEqual(count, distinct, answer)
            self.assertEqual(count, 40)
        again = self.world.owc(asker, 'crawl', 'http://big.test/*', '--limit', '2')
        self.assertEqual(len(self.world.captured(again)), 2)
        self.wait_for_count(asker, "SELECT count(*) FROM captures WHERE site='big.test'", count + 2)

    def test_only_the_holders_follow_and_a_returning_holder_finishes_the_same_files(self):
        ids, segments = self.predict(['big.test', 'status.test', 'other.test'])
        peers = {id: peer for peer, id in ids.items()}
        holders = [peers[id] for id in segments['big.test']]
        dispatch = self.ranking(self.world.peers[0], self.board(ids), ['big.test'], 'dispatch')['big.test']
        returning = min(holders[1:], key=lambda p: (ids[p] == dispatch[0], ids[p] == dispatch[1]))
        second, third = [p for p in holders if p != returning]
        asker, other = self.askers(ids, holders)
        query = "SELECT count(*) FROM captures WHERE site='big.test'"
        join = ("SELECT count(*) FROM captures c JOIN dom d USING(capture_id) "
                "JOIN documents t USING(capture_id) WHERE c.site='big.test' AND d.name='h1'")
        with ThreadPoolExecutor(1) as pool:
            crawl = pool.submit(self.world.owc, asker, 'crawl', 'http://big.test/*', '--limit', '40')
            deadline = time.monotonic() + 150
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
        self.wait_for_count(asker, query, 40, timeout=30)
        self.wait_for_count(other, query, 40, timeout=30)
        self.wait_for_count(other, join, 40, timeout=30)
        self.world.owc(returning, 'peer', 'start')
        deadline = time.monotonic() + 45
        while True:
            copies = [self.files(p) for p in holders]
            if (copies[0] == copies[1] == copies[2] and set(expected) <= set(copies[0])
                    and not any('open-' in f for f in copies[0])):
                break
            self.assertLess(time.monotonic(), deadline, copies)
            time.sleep(0.5)
        extra = set(copies[0]) - set(expected)
        if extra:
            prefix, = extra
            run('docker', 'exec', self.world.container(returning), 'python3', '-c', '''
from pathlib import Path
import sys
root = Path(sys.argv[1])
prefix = (root / sys.argv[2]).read_bytes()
assert prefix and any((root / name).read_bytes().startswith(prefix) for name in sys.argv[3:])
''', self.root, prefix, *expected)
        expected = copies[0]
        indexes = self.wait_for_indexes(ids, ['big.test'])
        deadline = time.monotonic() + 45
        while self.files(asker, inputs=True) or self.files(other, inputs=True):
            self.assertLess(time.monotonic(), deadline, [self.files(asker), self.files(other)])
            time.sleep(0.2)
        for peer in self.world.peers:
            self.wait_for_count(peer, query, 40)
            self.assertEqual(self.has_tables(peer, 'big.test'), ids[peer] in indexes['big.test'])
            self.assertEqual(json.loads(self.world.owc(peer, 'doctor', '--json'))['problems'], [])
        self.assertEqual(self.files(other, inputs=True), [])
        cross = self.world.owc(asker, 'crawl', 'http://*.test/*', '--from',
                               'http://status.test/redirect/other-site', '--limit', '2')
        self.assertEqual(self.world.captured(cross), {'http://status.test/redirect/other-site',
                                                      'http://other.test/landing'})
        deadline = time.monotonic() + 45
        while True:
            files = {p: self.files(p) for p in self.world.peers}
            if all(len(files[p]) == sum(ids[p] in group for group in segments.values())
                   + (len(expected) - 1 if p in holders else 0)
                   and not any('open-' in path for path in files[p]) for p in self.world.peers):
                break
            self.assertLess(time.monotonic(), deadline, files)
            time.sleep(0.5)
        indexes = self.wait_for_indexes(ids, list(segments))
        for site in ['status.test', 'other.test']:
            question = f"SELECT url, capture_id FROM captures WHERE site='{site}'"
            answers = set()
            for peer in self.world.peers:
                self.assertEqual(self.has_tables(peer, site), ids[peer] in indexes[site])
                self.wait_for_count(peer, f"SELECT count(*) FROM captures WHERE site='{site}'", 1)
                answers.add(self.world.owc(peer, 'sql', question).splitlines()[1])
            self.assertEqual(len(answers), 1)
        for peer in self.world.peers:
            self.assertEqual(json.loads(self.world.owc(peer, 'doctor', '--json'))['problems'], [])
        self.wait_for_count(asker, "SELECT count(*) FROM captures WHERE site IN ('status.test', 'other.test')", 2)
        other = next(p for p in ids if ids[p] not in indexes['big.test'])
        for id in indexes['big.test']:
            self.world.owc(peers[id], 'peer', 'stop')
        code, answer = self.world.run_owc(other, ['sql', query])
        self.assertNotEqual(code, 0, answer)
        if set(segments['big.test']) == set(indexes['big.test']):
            self.assertEqual(answer.strip(), 'owc: no root archiver confirmed the segment count for big.test')
        else:
            self.assertEqual(answer.strip(), 'owc: 0 of 1 peers answered; no holder could be read for big.test')


class SingleHolder(RankedWorld):
    world = World(peers=0, open_peers=1, auto_start=False)

    def test_the_first_queries_read_the_saved_page_through_the_ranking_after_repair(self):
        peer, = self.world.peers
        self.world.owc(peer, 'network', 'create', '--yes')
        self.world.owc(peer, 'crawl', 'http://big.test/', '--limit', '1')
        self.wait_for_count(peer, 'SELECT count(*) FROM pages', 1)
        self.world.owc(peer, 'peer', 'stop')
        for limit in [0, 1]:
            self.world.replace_file(peer, f'{self.root}/contribution.json', json.dumps({'cpu_millicores': limit}))
            if not limit:
                code, error = self.world.run_owc(peer, ['peer', 'start'])
                self.assertNotEqual(code, 0, error)
                self.assertIn('cpu_millicores', error)
        self.world.owc(peer, 'peer', 'start')
        identity = json.loads(self.world.owc(peer, 'status', '--json'))['peer']['peerId']
        self.board([peer])
        for sql in ['SELECT url, http_status, flags FROM captures LIMIT 10',
                    'SELECT site, host, pages, captures FROM hosts',
                    'SELECT url FROM pages LIMIT 10',
                    "SELECT p.url, d.text FROM dom d JOIN pages p USING (capture_id) WHERE d.name = 'h1' LIMIT 10",
                    "SELECT url FROM captures WHERE site='big.test'"]:
            answer = self.world.owc(peer, 'sql', sql)
            self.assertIn('big.test', answer.splitlines()[1])
            self.assertIn('1 of 1 peers answered', answer)
            if "site='big.test'" in sql:
                self.assertIn(identity, answer)
            self.assertIn('Coverage: 1 of 1 archived capture.', answer)
        self.assertTrue(self.has_tables(peer, 'big.test'))
        self.assertTrue(self.files(peer))
        self.assertEqual(json.loads(self.world.owc(peer, 'doctor', '--json'))['problems'], [])
        self.assertIn('captures', self.world.owc(peer, 'sql', 'SHOW TABLES'))
        self.assertIn('capture_id', self.world.owc(peer, 'sql', 'DESCRIBE captures'))


class FourPeers(RankedWorld):
    world = World(peers=0, open_peers=4, auto_start=False)

    def test_a_displaced_peer_never_answers_in_place_of_stopped_holders(self):
        ids, segments = self.predict(['big.test'], age=3)
        replacement, = [p for p in ids if ids[p] not in segments['big.test']]
        asker = next(p for p in ids if ids[p] == segments['big.test'][-1])
        others = [p for p in ids if p != asker]
        query = "SELECT count(*) FROM captures WHERE site='big.test'"
        self.world.owc(asker, 'crawl', 'http://big.test/', '--limit', '1')
        self.wait_for_count(asker, query, 1)
        deadline = time.monotonic() + 30
        while not self.files(asker) or any('open-' in f for f in self.files(asker)):
            self.assertLess(time.monotonic(), deadline)
            time.sleep(0.2)
        self.world.cut([asker], [replacement])
        self.world.replace_file(asker, f'{self.root}/contribution.json', json.dumps({'memory_bytes': 1, 'disk_bytes': 1}))
        board = self.board(ids, (ids[asker], 1))
        indexes = self.ranking(others[0], board, ['big.test'], 'index')
        self.assertNotIn(ids[asker], indexes['big.test'])
        self.assertNotIn(ids[asker], self.ranking(others[0], board, ['big.test'])['big.test'])
        deadline = time.monotonic() + 30
        while {row['peerId'] for row in board if row['holdsIndex']} != set(indexes['big.test']):
            self.assertLess(time.monotonic(), deadline, board)
            board = self.board(ids)
        for peer in others:
            self.wait_for_count(peer, query, 1)
            answer = self.world.owc(peer, 'sql', 'SELECT count(*) FROM captures')
            self.assertRegex(answer, '[23] of [34] peers answered')
            self.assertEqual(int(answer.splitlines()[1]), 1)
        self.world.owc(others[0], 'crawl', 'http://big.test/*', '--limit', '4')
        clients = {r['client'].rsplit(':', 1)[0] for r in self.world.requests()[1:]}
        self.assertNotIn(self.world.peer_address(asker), clients)
        for peer in others:
            self.world.owc(peer, 'peer', 'stop')
        self.assertTrue(self.files(asker))
        code, answer = self.world.run_owc(asker, ['sql', query])
        self.assertNotEqual(code, 0, answer)
        self.assertEqual(answer.strip(), 'owc: no root archiver confirmed the segment count for big.test')

    def test_only_the_three_predicted_holders_keep_the_same_files(self):
        ids, segments = self.predict(['big.test'], age=3, stay_up=32)
        writer, = [p for p in ids if ids[p] not in segments['big.test']]

        def settled(outside, count, absent=False, retiring=None):
            deadline = time.monotonic() + 45
            while True:
                files = {p: self.files(p) for p in ids}
                names = [files[p] for p in ids if p != outside]
                if retiring and not files[outside]:
                    self.assertTrue(all(set(retiring) <= set(self.files(p)) for p in ids if p != outside))
                if ((absent or not files[outside]) and len(names[0]) == count and names.count(names[0]) == 3
                        and not any('open-' in name for name in names[0])):
                    return names[0]
                self.assertLess(time.monotonic(), deadline, files)
                time.sleep(0.5)

        board = self.board(ids)
        dispatch = self.ranking(writer, board, ['big.test'], 'dispatch')['big.test']
        indexes = self.ranking(writer, board, ['big.test'], 'index')['big.test']
        archives = [p for p in ids if ids[p] in segments['big.test']]
        returning = next(p for p in archives if ids[p] not in dispatch[:2])
        dispatcher, second = [p for p in archives if p != returning]
        self.world.owc(dispatcher, 'crawl', 'http://big.test/', '--limit', '1')
        first = settled(writer, 1)
        query = "SELECT count(*) FROM captures WHERE site='big.test'"
        self.world.owc(returning, 'peer', 'stop')
        self.world.owc(dispatcher, 'crawl', 'http://big.test/about/7', '--limit', '1')
        deadline = time.monotonic() + 60
        while True:
            standby = self.files(writer)
            board = json.loads(self.world.owc(writer, 'board', '--json'))['board']
            if ids[returning] not in {row['peerId'] for row in board}:
                break
            self.assertLess(time.monotonic(), deadline, board)
            if ids[writer] not in indexes:
                self.assertEqual(standby, [])
            self.assertEqual(self.files(returning), first)
            self.assertTrue(all(set(first) <= set(self.files(p)) for p in [dispatcher, second]))
            self.wait_for_count(dispatcher, query, 2, timeout=30)
            time.sleep(0.5)
        replacement = settled(returning, 2, absent=True)
        self.assertEqual(self.files(returning), first)
        self.world.owc(returning, 'peer', 'start')
        before = settled(writer, 2, retiring=replacement)
        self.assertEqual(before, replacement)
        self.assertIn(first[0], before)
        self.wait_for_count(returning, query, 2)
        displaced = next(p for p in ids if p != writer)
        self.world.replace_file(displaced, f'{self.root}/contribution.json', json.dumps({'cpu_millicores': 20, 'memory_bytes': 2 << 30, 'disk_bytes': 1}))
        self.assertEqual(settled(displaced, 2), before)
        self.wait_for_indexes(ids, ['big.test'])


class TwoFleets(RankedWorld):
    world = World(peers=0, open_peers=4, auto_start=False)

    def start(self, **settings):
        *mine, other = self.world.peers
        ids, segments = self.predict(['big.test'], first_fleet=mine[1:], **settings)
        board = self.board(ids)
        self.assertEqual(len({row['fleetId'] for row in board}), 2)
        dispatch = self.ranking(other, board, ['big.test'], 'dispatch')['big.test']
        for chain in [segments['big.test'], dispatch]:
            self.assertIn(ids[other], chain[:2])
        return ids, mine, other

    def crawl(self, peer, address, limit):
        printed = self.world.owc(peer, 'crawl', address, '--limit', str(limit))
        self.assertEqual(len(self.world.captured(printed)), limit)

    def wait_for_copies(self, mine, other):
        deadline = time.monotonic() + 60
        while True:
            files = self.files(other)
            if files and not any('open-' in f for f in files) and any(self.files(p) == files for p in mine):
                return
            self.assertLess(time.monotonic(), deadline, files)
            time.sleep(0.5)

    def test_losing_every_peer_in_one_fleet_loses_no_confirmed_capture(self):
        ids, mine, other = self.start(age=3, stay_up=24)
        self.crawl(mine[0], 'http://big.test/*', 20)
        self.wait_for_copies(mine, other)
        for peer in mine:
            self.world.kill_peer(peer)
        deadline = time.monotonic() + 90
        while True:
            code, answer = self.world.run_owc(other, [
                'sql', "SELECT count(DISTINCT capture_id) FROM captures WHERE site='big.test'"])
            if code == 0 and answer.splitlines()[1].strip() == '20':
                break
            self.assertLess(time.monotonic(), deadline, answer)
            time.sleep(0.5)
        self.assertEqual(json.loads(self.world.owc(other, 'crawl', 'list', '--json')), [])

    def test_collection_carries_on_while_the_other_fleet_is_full_or_off(self):
        ids, mine, other = self.start(age=3)
        contribution = f'{self.root}/contribution.json'
        saved = run('docker', 'exec', self.world.container(other), 'cat', contribution)
        self.world.replace_file(other, contribution, json.dumps(json.loads(saved) | {'disk_bytes': 1}))
        self.board(ids, (ids[other], 1))
        self.crawl(mine[0], 'http://big.test/*', 4)
        self.assertEqual(self.files(other, inputs=True), [])
        self.world.replace_file(other, contribution, saved)
        self.wait_for_copies(mine, other)
        self.world.owc(other, 'peer', 'stop')
        self.crawl(mine[0], 'http://big.test/*', 3)


class TenPeers(RankedWorld):
    world = World(peers=0, open_peers=10, auto_start=False)

    def check_sites(self, ids, segments, names):
        expected = {peer: sorted(site for site in segments if ids[peer] in segments[site]) for peer in ids}
        self.assertGreaterEqual(sum(bool(group) for group in expected.values()), 6)
        self.assertEqual(sum(map(len, expected.values())), 60)
        deadline = time.monotonic() + 60
        while True:
            files = {p: [f for f in self.files(p) if 'open-' not in f
                         and (not names or f.split('/')[-1] in names.values())] for p in ids}
            if all(len(files[p]) == len(expected[p]) for p in ids):
                break
            self.assertLess(time.monotonic(), deadline, (files, expected))
            time.sleep(0.5)
        for peer in ids:
            rows = run('docker', 'exec', self.world.container(peer), 'python3', '-c', '''
import gzip, pathlib, sys
from urllib.parse import urlsplit
for file in pathlib.Path(sys.argv[1]).rglob('*.warc.gz'):
    if 'open-' in file.name:
        continue
    with gzip.open(file) as data:
        for line in data:
            if line.lower().startswith(b'warc-target-uri:'):
                print(urlsplit(line.split(None, 1)[1].decode().strip()).hostname, file.name)
                break
''', self.root)
            held = []
            for line in rows.splitlines():
                site, name = line.split()
                if site not in segments:
                    continue
                held.append(site)
                self.assertEqual(name, names.setdefault(site, name))
            self.assertEqual(sorted(held), expected[peer])

    def test_twenty_sites_each_end_on_their_predicted_three_holders(self):
        sites = [f'site-{i}.test' for i in range(20)]
        ids = self.prepare(20)
        first = self.world.peers[0]
        peers = {id: peer for peer, id in ids.items()}
        board = [{'peerId': id, 'fleetId': id, 'storageOffered': 1} for id in peers]
        order = self.ranking(first, board, ['big.test'])['big.test']
        newcomer = next(peers[id] for id in order[1:] if peers[id] != first)
        original = {p: id for p, id in ids.items() if p != newcomer}
        for peer in original:
            self.world.owc(peer, 'peer', 'start')
        before = self.ranking(first, self.board(original), sites)
        after = self.ranking(first, board, sites)
        moved = [site for site in sites if before[site] != after[site]]
        self.assertEqual(moved, [site for site in sites if ids[newcomer] in after[site]])
        for site in sites:
            url = f'http://{site}/'
            self.assertEqual(self.world.captured(self.world.owc(first, 'crawl', url, '--limit', '1')), {url})
        names = {}
        self.check_sites(original, before, names)
        self.wait_for_indexes(original, sites)
        archiver = peers[order[0]]

        def arrivals():
            return [r for r in self.world.requests() if r['host'].split(':')[0].split('.')[-2:] == ['big', 'test']]

        def received(request):
            return datetime.fromisoformat(request['time'].replace('Z', '+00:00')).timestamp()

        started = time.time()
        with ThreadPoolExecutor(1) as pool:
            crawl = pool.submit(self.world.run_owc, archiver, ['crawl', 'http://big.test/*', '--limit', '45'])
            deadline = time.monotonic() + 30
            while len(arrivals()) < 2:
                self.assertLess(time.monotonic(), deadline)
                time.sleep(0.2)
            self.world.owc(newcomer, 'peer', 'start')
            self.assertEqual(self.ranking(first, self.board(ids), sites), after)
            while not any('open-' in f for f in self.files(newcomer)):
                self.assertLess(time.monotonic(), deadline, self.files(newcomer))
                time.sleep(0.2)
            self.assertLess(received(arrivals()[0]) - started, 30)
            fresh = ['other.test', 'formats.test', 'status.test', 'trap.test', 'feeds.test']
            stable = next(site for site, group in self.ranking(first, board, fresh).items() if group[0] != ids[newcomer])
            asked = time.time()
            self.world.owc(first, 'crawl', f'http://{stable}/', '--limit', '1')
            delay = received(next(r for r in self.world.requests() if r['host'] == stable)) - asked
            self.assertLess(delay, 30)
            for site in moved:
                code, answer = self.world.run_owc(newcomer, ['sql', f"SELECT count(*) FROM captures WHERE site='{site}'"])
                if code:
                    self.assertIn('0 of 1 peers answered', answer)
                else:
                    self.assertEqual(int(answer.splitlines()[1]), 1, answer)
            self.check_sites(ids, after, names)
            self.wait_for_indexes(ids, sites)
            self.assertFalse(crawl.done())
            limit = next(size for size in (16 << 20, 4 << 20, 1 << 20) if self.ranking(first, [
                row | {'storageOffered': size} if row['peerId'] == ids[archiver] else row
                for row in self.board(ids)], ['big.test'])['big.test'][0] == order[1])
            self.world.replace_file(archiver, f'{self.root}/contribution.json', json.dumps({'cpu_millicores': 20, 'memory_bytes': 2 << 30, 'disk_bytes': limit}))
            remaining = self.board(ids, (ids[archiver], limit))
            current = self.ranking(first, remaining, ['big.test'])['big.test']
            self.assertEqual(current[0], order[1])
            code, answer = crawl.result(timeout=100)
            self.assertEqual(code, 0, answer)
        self.assertEqual(len(arrivals()), 45)
        for request, next_request in zip(arrivals(), arrivals()[1:]):
            self.assertGreaterEqual(received(next_request) - received(request), max(1, request['duration_ms'] / 1000))
        self.check_unreachable_holder(archiver, ids, first, after, remaining, names)

    def check_unreachable_holder(self, dispatcher, ids, first, after, remaining, names):
        peers = {id: peer for peer, id in ids.items()}
        site = next(site for site in after if ids[dispatcher] not in after[site])
        displaced = peers[after[site][-1]]
        rest = [r for r in remaining if r['peerId'] != ids[displaced]]
        replacement, = set(self.ranking(first, rest, [site])[site]) - set(after[site])
        self.world.cut([displaced], [peers[replacement]])
        self.world.replace_file(displaced, f'{self.root}/contribution.json', json.dumps({'cpu_millicores': 20, 'memory_bytes': 2 << 30, 'disk_bytes': 1}))
        deadline = time.monotonic() + 30
        while True:
            entries = json.loads(self.world.owc(displaced, 'logs', '--json', '--limit', '100'))['entries']
            if any(e['fields'].get('site') == site and e['fields'].get('holder') == replacement
                   and e['fields'].get('message') == 'keeping site until holder confirms' for e in entries):
                break
            self.assertLess(time.monotonic(), deadline, entries)
            time.sleep(0.5)
        self.assertTrue(any(f.endswith(names[site]) for f in self.files(displaced)))
