import json
import subprocess
import time

from testworld.tests.test_keep import RankedWorld
from testworld.world import World, run


class DeletePeer(RankedWorld):
    world = World(peers=0, open_peers=2, auto_start=False)

    def test_delete_waits_for_another_fleet_and_stops_leaving_when_interrupted(self):
        ids, _ = self.predict(['big.test'], age=3)
        here, other = self.world.peers
        self.world.kill_peer(other)
        self.world.owc(here, 'crawl', 'http://big.test/*', '--limit', '1')
        query = "SELECT count(*) FROM captures WHERE site='big.test'"
        self.wait_for_count(here, query, 1, timeout=30)

        def offered(amount):
            deadline = time.monotonic() + 15
            while True:
                board = json.loads(self.world.owc(here, 'board', '--json'))['board']
                offers = {row['peerId']: row['storageOffered'] for row in board}
                if offers.get(ids[here]) == amount:
                    return
                self.assertLess(time.monotonic(), deadline, offers)
                time.sleep(0.2)

        container = self.world.container(here)
        with subprocess.Popen(['docker', 'exec', container, 'sh', '-c',
                               'echo $$ > /tmp/deleting; exec owc peer delete --yes']) as command:
            offered(0)
            run('docker', 'exec', container, 'sh', '-c', 'kill -KILL "$(cat /tmp/deleting)"')
            self.assertNotEqual(command.wait(timeout=10), 0)
        offered(1 << 30)
        self.assertTrue(self.files(here))
        code, message = self.world.run_owc(here, ['peer', 'delete', '--yes'])
        self.assertNotEqual(code, 0)
        self.assertIn('1 site (big.test)', message)
        self.assertIn('Nothing was deleted', message)
        offered(1 << 30)
        self.assertTrue(self.files(here))
        self.world.owc(here, 'peer', 'stop')
        self.world.owc(other, 'peer', 'start')
        deleted = self.world.owc(here, 'peer', 'delete', '--yes')
        self.assertNotIn('could not confirm', deleted)
        self.assertIn('Only one copy', deleted)
        self.assertIn('1 site (big.test)', deleted)
        self.assertTrue(self.files(other))
        self.wait_for_count(other, query, 1, timeout=30)
        deadline = time.monotonic() + 5
        while True:
            board = json.loads(self.world.owc(other, 'board', '--json'))['board']
            if ids[here] not in {row['peerId'] for row in board}:
                break
            self.assertLess(time.monotonic(), deadline, board)
            time.sleep(0.1)
        deadline = time.monotonic() + 60
        while True:
            code, answer = self.world.run_owc(other, ['sql', '--require-complete', query])
            if code == 0:
                break
            self.assertIn('still moving data', answer)
            self.assertLess(time.monotonic(), deadline, answer)
            time.sleep(1)
        self.assertEqual(answer.splitlines()[1].strip(), '1')


class DeleteWithOneCopy(RankedWorld):
    world = World(peers=0, open_peers=4, auto_start=False)

    def test_delete_names_the_site_when_one_holder_is_off_and_one_is_full(self):
        ids, sites = self.predict(['big.test'], age=3)
        ranked = sites['big.test']
        peers = {id: peer for peer, id in ids.items()}
        here, other, off = [peers[id] for id in ranked]
        full = next(p for p in ids if ids[p] not in ranked)
        self.world.replace_file(full, f'{self.root}/contribution.json', json.dumps({'disk_bytes': 1}))
        self.board(ids, (ids[full], 1))
        self.world.kill_peer(off)
        self.world.owc(here, 'crawl', 'http://big.test/', '--limit', '1')
        deadline = time.monotonic() + 30
        while not self.files(here):
            self.assertLess(time.monotonic(), deadline)
            time.sleep(0.2)
        deleted = self.world.owc(here, 'peer', 'delete', '--yes')
        self.assertIn('Only one copy', deleted)
        self.assertIn('1 site (big.test)', deleted)
        self.assertTrue(self.files(other))
        deadline = time.monotonic() + 5
        while True:
            board = json.loads(self.world.owc(other, 'board', '--json'))['board']
            if ids[here] not in {row['peerId'] for row in board}:
                break
            self.assertLess(time.monotonic(), deadline, board)
            time.sleep(0.1)
        self.wait_for_count(other, "SELECT count(*) FROM captures WHERE site='big.test'", 1, timeout=30)


class InterruptedDeletion(RankedWorld):
    world = World(peers=0, open_peers=2, auto_start=False)

    def test_deletion_waits_for_confirmation_when_the_command_or_the_peer_died_after_the_marker(self):
        ids, _ = self.predict(['big.test'], age=3)
        first, second = self.world.peers
        self.world.owc(first, 'crawl', 'http://big.test/', '--limit', '1')
        deadline = time.monotonic() + 20
        while not all(self.files(peer) for peer in ids):
            self.assertLess(time.monotonic(), deadline)
            time.sleep(0.1)
        for peer in (first, second):
            container = self.world.container(peer)
            run('docker', 'exec', container, 'python3', '-c', '''
import os, pathlib, signal, subprocess, sys, time
marker = pathlib.Path(sys.argv[1]) / 'deleting'
daemon = int(subprocess.check_output(['pidof', 'owc']))
args = ['owc', 'peer', 'delete', '--yes']
if sys.argv[2] == 'peer':
    args.append('--discard')
with subprocess.Popen(args) as command:
    deadline = time.monotonic() + 40
    while not marker.exists():
        assert command.poll() is None
        assert time.monotonic() < deadline
        time.sleep(0.001)
    command.kill()
    if sys.argv[2] == 'peer':
        os.kill(daemon, signal.SIGKILL)
    assert command.wait(timeout=5) != 0
    assert marker.read_text() == sys.argv[3]
''', self.root, 'command' if peer == first else 'peer', ids[peer])
            self.assertTrue(self.world.wait_until_owc_is_gone(peer))
            self.assertTrue(self.files(peer))
            code, message = self.world.run_owc(peer, ['peer', 'start'])
            self.assertNotEqual(code, 0)
            self.assertIn('To finish, run `owc peer delete`.', message)
            code, message = self.world.run_owc(peer, ['peer', 'delete'])
            self.assertNotEqual(code, 0)
            self.assertIn('confirm', message)
            self.assertIn('standard WARC', message)
            self.assertTrue(self.files(peer))
            self.world.owc(peer, 'peer', 'delete', '--yes')
            run('docker', 'exec', container, 'test', '!', '-e', self.root)
