import json
import time

from testworld.world import CUT_TABLE, World, WorldTest, run


class Reconnect(WorldTest):
    world = World(peers=0, open_peers=3, auto_start=False)

    def status(self, peer):
        return json.loads(self.world.owc(peer, "status", "--json"))["peer"]

    def contribution(self, peer, roles, **limits):
        run("docker", "exec", "-i", self.world.container(peer), "tee", "/root/.local/share/owc/peer/contribution.json",
            input=json.dumps({"roles": roles, **limits}))

    def wait_for_contribution(self, peer, neighbour, role):
        deadline = time.monotonic() + 40
        while True:
            neighbours = self.status(peer)["neighbours"]
            contribution = neighbours.get(neighbour)
            if contribution and role in contribution["roles"]:
                return contribution
            self.assertLess(time.monotonic(), deadline, neighbours)
            time.sleep(0.5)

    def test_creator_rejoins_the_chain_to_repair_five_captures(self):
        self.repair("open-1", "open-2")

    def test_joiner_rejoins_the_same_index_writer_to_repair_five_captures(self):
        self.repair("open-2", "open-1")

    def repair(self, creator, joiner):
        world = self.world
        alice, bob, dave = world.peers
        for peer, inviter in [(creator, None), (joiner, creator), (dave, bob)]:
            if inviter is None:
                world.owc(peer, "network", "create", "--no-start", "--max-age-seconds", "6")
            else:
                ticket = world.owc(inviter, "network", "invite").strip()
                world.owc(peer, "network", "join", ticket, "--no-start")
            if peer == bob:
                self.contribution(bob, ["storage:index"], cpu_millicores=0)
            else:
                self.contribution(peer, ["storage:archive"] if peer == alice else [])
            world.owc(peer, "peer", "start")
        writer = self.status(bob)["peerId"]
        self.wait_for_contribution(dave, writer, "storage:index")
        self.assertEqual(self.wait_for_contribution(alice, writer, "storage:index")["cpu_millicores"], 0)
        world.owc(alice, "crawl", "http://big.test/*", "--limit", "5")
        requests = world.requests()
        self.assertEqual(len(requests), 5)
        for peer in world.peers:
            world.set_rules(peer, f"table ip {CUT_TABLE} {{\n  chain leaving {{ type filter hook output priority -10; "
                            f"ip daddr {world.server_address} drop; }}\n}}\n")
        deadline = time.monotonic() + 60
        while True:
            events = world.events_on(alice)
            if any(e["what"] == "index_check" and e["outcome"] == "pending" for e in events):
                break
            self.assertLess(time.monotonic(), deadline, events)
            time.sleep(0.5)
        ids = [e["capture_id"] for e in events if e["what"] == "archive" and e["outcome"] == "confirmed"]
        self.assertEqual(len(ids), 5)
        self.assertEqual(len(set(ids)), 5)
        self.assertFalse(any(e["what"] == "index" and e["outcome"] == "accepted" for e in events))
        self.contribution(bob, ["storage:index", "compute:parse", "compute:sql"])
        world.owc(alice, "peer", "stop")
        world.owc(alice, "peer", "start")
        self.wait_for_contribution(alice, writer, "compute:parse")
        deadline = time.monotonic() + 90
        while True:
            code, output = world.run_owc(dave, ["sql", "SELECT capture_id FROM captures"])
            if code == 0:
                rows = [row.strip() for row in output.splitlines()[1:-1]]
                if len(rows) >= 5:
                    self.assertCountEqual(rows, ids)
                    break
            else:
                self.assertTrue("incomplete" in output or "stale" in output, output)
            self.assertLess(time.monotonic(), deadline, output)
            time.sleep(0.5)
        repaired = [e["capture_id"] for e in world.events_on(alice)
                    if e["what"] == "index_repair" and e["outcome"] == "accepted" and e["peer"] == writer]
        self.assertCountEqual(repaired, ids)
        self.assertEqual(world.requests(), requests)
