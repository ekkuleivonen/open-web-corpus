import unittest

from testworld.world import World


class Comparison(unittest.TestCase):
    def test_fifty_open_peers_do_not_take_a_router_address(self):
        world = World(peers=0, open_peers=50, routers=['closed'] * 4)
        world.number = 0
        addresses = [world.peer_address(p) for p in world.peers]
        addresses.extend(world.router_outside_for(i) for i in range(4))
        self.assertEqual(len(set(addresses)), len(addresses))

    def test_small_sites_are_distinct_sites_not_subdomains_of_replay_test(self):
        from testserver.app import App
        from testworld.pages import pages
        from urllib.parse import urlsplit

        app = App()
        app.hosts = app._hosts()
        manifest = pages(app, 'small', 1000)
        self.assertEqual(len({urlsplit(url).hostname.split('.')[-2] for url in manifest}), 1000)
        for url, source in manifest.items():
            entry = app.replay.by_address[urlsplit(url).hostname, '/']
            self.assertEqual(source, f'{entry.batch}/{entry.id}')

    def test_three_visits_to_one_url_are_not_three_copies(self):
        from testworld.comparison import by_capture

        records = by_capture({'a': {'1': 'url'}, 'b': {'2': 'url'}, 'c': {'3': 'url'}})
        self.assertEqual([len(r['peers']) for r in records.values()], [1, 1, 1])

    def test_predict_uses_the_agreed_offers_and_preserves_archive_order(self):
        import json
        from unittest.mock import patch
        from testworld.comparison import ComparisonWorld, SCENARIOS

        world = ComparisonWorld(SCENARIOS['keep'], 'test', '/tmp/owc')
        world.name = 'test'
        ids = dict(zip(world.peers, 'abcd'))
        rows = [{'peerId': key, 'storageOffered': weight} for key, weight in zip('abcd', [1, 2, 3, 4])]
        with patch.object(world, 'owc', return_value=json.dumps({'board': rows})), patch(
                'testworld.comparison.run', return_value='nanoseconds 3\nsample.test d b a\n') as ranking:
            self.assertEqual(world.predict(ids, ['sample.test']), {'sample.test': [world.peers[i] for i in (3, 1, 0)]})
            self.assertEqual(ranking.call_args.kwargs['input'], 'peer a 1\npeer b 2\npeer c 3\npeer d 4\nkey sample.test\ntake 3\n')
            for row in rows:
                row.update(cpuMillicores=500, memoryBytes=4000)
            with patch.object(world, 'owc', return_value=json.dumps({'board': rows})):
                world.predict(ids, ['sample.test'])
                self.assertTrue(ranking.call_args.kwargs['input'].startswith('job archive\noffer a 1 500 4000\n'))
            for row in rows:
                row.update(fleetId='mine')
            with patch.object(world, 'owc', return_value=json.dumps({'board': rows})):
                world.predict(ids, ['sample.test'])
                self.assertTrue(ranking.call_args.kwargs['input'].startswith('job archive\noffer a mine 1 500 4000 1\n'))
            ranking.return_value = 'nanoseconds 3\nsample.test d b b\n'
            with self.assertRaisesRegex(ValueError, 'ranking'):
                world.predict(ids, ['sample.test'])

    def test_worst_is_lowest_rate_but_longest_wait_and_failure_is_not_zero(self):
        from testworld.compare import summary

        runs = [{'metrics': {'kept_per_second': n, 'question_seconds': n}} for n in (1, 3, 4, 6)]
        runs.append({'failure': 'missing copy', 'metrics': {'kept_per_second': 0}})
        self.assertEqual(summary(runs), {'kept_per_second': {'median': 3.5, 'worst': 1},
                                         'question_seconds': {'median': 3.5, 'worst': 6}})

    def test_a_newly_free_subnet_cannot_change_the_saved_invitation_address(self):
        from unittest.mock import patch
        from testworld.world import Missing, free_number

        with patch('testworld.world.run', side_effect=['net', '30.77.0.0/24']):
            self.assertEqual(free_number(numbers=[2]), 2)
        with patch('testworld.world.run', side_effect=['net', '30.77.2.0/24']):
            with self.assertRaisesRegex(Missing, 'busy'):
                free_number(numbers=[2])

    def test_site_load_includes_repeated_requests_but_not_other_sites(self):
        from testworld.compare import site_load

        result = {'metrics': {'crawl_seconds': 2}}
        requests = [{'host': host, 'client': 'a:80', 'bytes_sent': 3, 'duration_ms': 1, 'time': f'2026-12-17T00:00:0{second}Z'}
                    for host, second in [('a', 1), ('b', 0), ('a', 0)]]
        site_load(requests, result)
        self.assertEqual(result['metrics']['requests_per_second'], 1.5)
        self.assertEqual(result['metrics']['busiest_site_requests_per_second'], 1)
        self.assertEqual(result['sites']['b']['requests_per_second'], 0.5)
        self.assertEqual(result['metrics']['peak_site_requests_in_one_second'], 1)
        self.assertEqual(result['metrics']['minimum_site_gap_seconds'], 1)
        site_load(requests + [requests[-1]], result)
        self.assertEqual(result['metrics']['peak_site_requests_in_one_second'], 2)
        self.assertEqual(result['metrics']['peak_site_overlap'], 2)
        site_load(requests + [dict(requests[-1], time='2026-12-17T00:00:00.001Z')], result)
        self.assertEqual(result['metrics']['peak_site_overlap'], 1)
        self.assertEqual(result['metrics']['peak_site_requests_in_one_second'], 2)

    def test_a_supplied_main_binary_cannot_pass_for_a_build_using_holders(self):
        from unittest.mock import patch
        from testworld.comparison import ComparisonWorld, SCENARIOS

        world = ComparisonWorld(SCENARIOS['keep'], 'test', '/tmp/owc')
        status = {'archives': {}}
        with patch.object(world, 'replace_file'), patch.object(world, 'start'), patch.object(world, 'status_of', return_value=status):
            with self.assertRaisesRegex(ValueError, 'placement'):
                world.placement('holders', {p: p for p in world.peers}, ['http://sample.test/'])

    def test_an_empty_success_is_not_an_honest_failure_when_a_holder_stops(self):
        from unittest.mock import Mock
        from testworld.comparison import SCENARIOS
        from testworld.compare import ask

        world = Mock(scenario=SCENARIOS['down'], others=['reader'])
        world.status_of.return_value = {'sql': []}
        world.traffic.return_value = (0, 0)
        world.run_owc.return_value = (0, 'count(*)\n0\n(1 row)')
        result = {'metrics': {}, 'reader': 'reader', 'holders': {}}
        with self.assertRaisesRegex(ValueError, 'wrong answer without error'):
            ask(world, result)
        self.assertIsNone(result['answer']['connections'])
        self.assertNotIn('sql_workers', result['metrics'])

    def test_retries_count_towards_load_but_cannot_replace_another_page(self):
        from collections import Counter
        from testworld.compare import check_requests

        request = {'host': 'sample.test', 'target': '/', 'status': 200, 'client_closed_early': False}
        expected = Counter(['http://sample.test/'])
        check_requests([request, request], expected)
        expected['http://sample.test/missing'] = 1
        with self.assertRaisesRegex(ValueError, 'Missing visits: 1'):
            check_requests([request, request], expected)

    def test_large_byte_counts_remain_separate_in_both_columns(self):
        from testworld.compare import table

        stats = {'median': 1886400, 'worst': 2265500}
        reports = [{'way': name, 'runs': [], 'question': '', 'summary': {'tx_bytes': stats}}
                   for name in ('origin-main', 'holders')]
        self.assertEqual(len(table(reports).splitlines()[-1].split()), 7)

    def test_an_older_baseline_cannot_share_the_eight_second_seal_age(self):
        from unittest.mock import patch
        from testworld.compare import builds

        with patch('testworld.compare.release', return_value='/bin/owc'), patch(
                'testworld.compare.run', return_value='owc 0.1.29\n'):
            with self.assertRaisesRegex(SystemExit, '0.1.30'):
                dict(builds(('origin-main',)))

    def test_one_trial_in_each_before_the_next_round(self):
        from pathlib import Path
        from tempfile import TemporaryDirectory
        from unittest.mock import patch
        from testworld.compare import builds, compare

        ways = ('origin-main', 'holders')
        with patch('testworld.compare.release', return_value='/bin/owc') as release, patch(
                'testworld.compare.run', side_effect=['owc 0.1.30\n', 'digest', 'digest']):
            releases = dict(builds(ways))
        self.assertEqual(release.call_count, 2)
        with TemporaryDirectory() as path, patch('testworld.compare.attempt') as attempt:
            compare('keep', ways, 'test', Path(path) / 'keep', releases, False)
            self.assertEqual([(c.args[1]['way'], c.args[5]) for c in attempt.call_args_list],
                             [(way, i) for i in range(1, 6) for way in ways])

    def test_three_copies_on_another_sites_holders_do_not_count(self):
        from testworld.comparison import ComparisonWorld, SCENARIOS

        world = ComparisonWorld(SCENARIOS['cross'], 'test', '/tmp/owc')
        holders = {'status.test': world.peers[:3], 'other.test': world.peers[1:4]}
        record = {'url': 'http://other.test/landing', 'peers': world.peers[:3]}
        self.assertTrue(world.kept(record, {}))
        self.assertFalse(world.kept(record, holders))
        record['peers'] = world.peers[1:4]
        self.assertTrue(world.kept(record, holders))

    def test_world_limit_covers_the_server_and_routers_without_pricing_out_fetchers(self):
        from unittest.mock import patch
        from testworld.comparison import ComparisonWorld, SCENARIOS

        with patch.dict('os.environ', WORLD_CGROUP_PARENT='comparison.slice'):
            world = ComparisonWorld(SCENARIOS['history'], 'test', '/tmp/owc')
        world.name = 'test'
        world.number = 0
        services = world.compose(world.target)['services']
        self.assertTrue(all(s['cgroup_parent'] == 'comparison.slice' for s in services.values()))
        self.assertTrue(all(services[p]['mem_limit'] == '3g' for p in world.peers))

    def test_reducing_only_pages_keeps_the_full_number_of_fetchers(self):
        from testworld.compare import reduced

        self.assertEqual(reduced('fetch').peers, 4)
        self.assertEqual(reduced('fetch', full_peers=True).peers, 50)
        self.assertEqual(reduced('fetch', full_peers=True).pages, 12)

    def test_an_incomplete_live_answer_does_not_erase_the_load_on_the_site(self):
        from threading import Event
        from unittest.mock import Mock, patch
        from testworld.compare import sample
        from testworld.comparison import Scenario

        world = Mock(scenario=Scenario(1, 'open', 'site', 1, 'live'), others=[], peers=['writer'])
        asked = Event()
        world.crawl.side_effect = lambda pages: asked.wait(5)
        world.status_of.return_value = {'activeCrawls': 1}
        request = {'host': 'sample.test', 'target': '/', 'status': 200, 'client_closed_early': False,
                   'time': '2026-12-17T00:00:00Z', 'bytes_sent': 12, 'duration_ms': 1, 'client': 'a:80'}
        world.requests.return_value = [request] * 3
        world.copies.return_value = {'id': {'url': 'http://sample.test/', 'peers': ['writer']}}
        result = {'metrics': {}}

        def incomplete(world, result):
            asked.set()
            raise ValueError('incomplete')

        with patch('testworld.compare.ask', incomplete), self.assertRaisesRegex(ValueError, 'incomplete'):
            sample(world, result, {'http://sample.test/': 'test'}, {})
        self.assertEqual(result['sites']['sample.test']['requests'], 3)
        self.assertGreater(result['metrics']['captures_per_second'], 0)

    def test_remote_questions_use_neither_the_writer_nor_a_holder(self):
        from testworld.comparison import ComparisonWorld
        from testworld.compare import reduced

        for name in ('count', 'history', 'live', 'join', 'down'):
            scenario = reduced(name)
            world = ComparisonWorld(scenario, 'test', '/tmp/owc')
            holders = world.others[:3]
            self.assertEqual(len(holders), 3)
            self.assertNotIn(world.reader({'sample.test': holders}), [world.writer, *holders])
            self.assertEqual(world.reader({'sample.test': world.others[-3:]}), world.others[0])
            with self.assertRaisesRegex(ValueError, 'asking peer'):
                world.reader({'sample.test': world.others})

    def test_an_ordinary_local_count_cannot_pass_as_a_holder_answer(self):
        from unittest.mock import Mock
        from testworld.comparison import SCENARIOS
        from testworld.compare import ask

        world = Mock(scenario=SCENARIOS['count'])
        world.status_of.return_value = {'sql': []}
        world.traffic.return_value = (0, 0)
        world.run_owc.return_value = (0, 'count(*)\n6\n(1 row, 0.1 s, no known local indexing backlog)')
        result = {'metrics': {}, 'reader': 'reader', 'holders': {'sample.test': ['a', 'b', 'c']}}
        with self.assertRaisesRegex(ValueError, 'Missing holder coverage'):
            ask(world, result)
        world.run_owc.return_value = (0, 'count(*)\n6\n(1 row, 0.1 s, 1 of 1 peers answered. Coverage: 6 of 6 archived captures.)')
        ask(world, result)
        self.assertEqual(result['answer']['outcome'], 'correct')

    def test_only_a_finished_or_capped_crawl_can_confirm_a_handoff(self):
        from unittest.mock import patch
        from testworld.comparison import ComparisonWorld, SCENARIOS

        world = ComparisonWorld(SCENARIOS['cross'], 'test', '/tmp/owc')
        world.crawls = True
        with patch.object(world, 'owc', return_value='crawl for http://*.test/*: finished, 2 pages captured\n'):
            self.assertEqual(world.collect([], 2), 0)
        with patch.object(world, 'owc', return_value='crawl 1 of http://*.test/*: capped, 2 pages captured\n'):
            with self.assertRaisesRegex(ValueError, 'Expected crawls'):
                world.collect([], 2)

    def test_join_has_the_same_first_checkpoint_before_waiting_for_new_holders(self):
        from unittest.mock import Mock, patch
        from testworld.compare import join

        world = Mock(peers=['a', 'b'], newcomer='b', weights={'a': 1, 'b': 2})
        world.status_of.return_value = {'fleetIds': {'key'}}
        world.predict.return_value = {'site': ['b', 'a']}
        world.copies.return_value = {'capture': {'peers': ['a', 'b']}}
        result = {'metrics': {}, 'peers': {'a': 'other', 'b': 'key'}, 'holders': {'site': ['a']}}
        with patch('testworld.compare.movement') as movement:
            join(world, result, {'capture': {'peers': ['a']}}, {})
            self.assertEqual([c.args[2] for c in movement.call_args_list], ['join', 'join_holders'])
        self.assertEqual(result['holders_after_join'], {'site': ['b', 'a']})
        self.assertLessEqual(result['metrics']['join_known_seconds'], result['metrics']['join_holders_observed_seconds'])

    def test_a_trial_deadline_records_one_failure_and_removes_only_its_world(self):
        import json
        from pathlib import Path
        from tempfile import TemporaryDirectory
        from unittest.mock import patch
        from testworld.compare import attempt
        from testworld.comparison import ComparisonWorld, SCENARIOS

        with TemporaryDirectory() as path, patch('testworld.compare.multiprocessing.Process') as process, \
                patch.object(ComparisonWorld, 'down', autospec=True) as down:
            process.return_value.exitcode = None
            report = {'way': 'holders', 'runs': []}
            attempt(SCENARIOS['keep'], report, 'test', Path(path), '/bin/owc', 1, False)
            process.return_value.kill.assert_called_once()
            self.assertEqual(down.call_args.args[0].name, Path(path).name)
            saved = json.loads((Path(path) / 'holders.json').read_text())
            self.assertEqual(len(saved['runs']), 1)
            self.assertIn('Trial deadline', saved['runs'][0]['failure'])

    def test_no_trial_starts_after_the_cutoff(self):
        from pathlib import Path
        from tempfile import TemporaryDirectory
        from unittest.mock import patch
        from testworld.compare import compare

        with TemporaryDirectory() as path, patch.dict('os.environ', STOP_AT='2000-01-01T00:00:00+00:00'), \
                patch('testworld.compare.attempt') as attempt:
            with self.assertRaisesRegex(SystemExit, 'Stopped before keep holders trial 1'):
                compare('keep', ['holders'], 'test', Path(path) / 'keep', {'holders': ('/bin/owc', {})}, False)
            attempt.assert_not_called()
