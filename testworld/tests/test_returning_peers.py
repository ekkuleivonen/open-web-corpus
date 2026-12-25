import json
import time

from testworld.tests.test_keep import RankedWorld
from testworld.world import World


class ReturningPeers(RankedWorld):
    world = World(peers=0, open_peers=3, auto_start=False)

    def test_new_reports_restore_answers_after_two_peers_are_killed(self):
        ids = self.prepare(20)
        for peer in ids:
            self.world.owc(peer, 'peer', 'start')
        self.board(ids)
        a, b, reader = self.world.peers

        def posted():
            board = json.loads(self.world.owc(reader, 'board', '--json'))['board']
            return {row['peerId']: row['postedAtSeconds'] for row in board}

        def ask():
            return self.world.owc(reader, 'sql', 'SELECT count(*) FROM captures')

        self.assertIn('3 of 3 peers answered', ask())
        before = posted()
        for peer in (a, b):
            self.world.kill_peer(peer)
        self.assertIn('1 of 3 peers answered', ask())
        repeated = time.monotonic()
        self.assertIn('1 of 3 peers answered', ask())
        self.assertLess(time.monotonic() - repeated, 5)
        for peer in (a, b):
            self.world.owc(peer, 'peer', 'start')
        started = time.monotonic()
        while True:
            current = posted()
            if all(current.get(ids[p], 0) > before[ids[p]] for p in (a, b)):
                break
            self.assertLess(time.monotonic() - started, 30, current)
            time.sleep(0.1)
        seen = time.monotonic()
        while True:
            answer = ask()
            elapsed = time.monotonic() - seen
            self.assertLess(elapsed, 5, answer)
            if '3 of 3 peers answered' in answer:
                break
            time.sleep(0.1)
        print(f'New reports after {seen - started:.2f}s, three answers {elapsed:.2f}s later')
