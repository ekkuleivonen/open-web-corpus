import time

from testworld.tests.test_open_lines import parse_status, start_open_cluster
from testworld.world import CommandFailed, World, WorldTest

SHIFT_SECS = 60
OPENS = [f"open-{number}" for number in range(1, 9)]
LAPTOPS = ["laptop-1", "laptop-2", "laptop-3"]
EVERYONE = [*OPENS, *LAPTOPS]


def parse_list(printed):
    parsed = {"reliable_peers": [], "watchers": []}
    for line in printed.splitlines():
        if line.startswith("reliable peer "):
            parsed["reliable_peers"].append(line.split()[2])
        elif line.startswith("watcher "):
            parsed["watchers"].append(line.split()[1])
        elif line.startswith("librarians of shelf "):
            parsed["librarians"] = line.split(" = ", 1)[1].split()
        elif " = " in line:
            key, value = line.split(" = ", 1)
            parsed[key] = value
    return parsed


def held_list(world, peer):
    try:
        return parse_list(world.owc(peer, "network", "reliable"))
    except CommandFailed as failed:
        return {"problem": failed.output.strip(), "shift": None, "fingerprint": None, "librarians": [],
                "ranked": "0", "reliable": "0", "reliable_peers": []}


def lists(world, peers):
    return {peer: held_list(world, peer) for peer in peers}


def wait_for_lists(world, peers, predicate, label, timeout):
    deadline = time.monotonic() + timeout
    last = {}
    while time.monotonic() < deadline:
        last = lists(world, peers)
        if predicate(last):
            return last
        time.sleep(2.0)
    raise AssertionError(f"never {label}; last lists: {last}")


def one_list(held):
    return len({(item["shift"], item["fingerprint"], tuple(item["librarians"])) for item in held.values()}) == 1


def ranking_all(count):
    def check(held):
        return one_list(held) and all(
            int(item["ranked"]) == count and int(item["reliable"]) == 3 for item in held.values()
        )
    return check


class ReliablePeers(WorldTest):
    world = World(peers=len(LAPTOPS), open_peers=len(OPENS), auto_start=False)

    def test_a_network_grows_from_one_peer_to_three_reliable_peers_and_the_smaller_side_of_a_cut_keeps_its_list(self):
        world = self.world
        addrs, ids = start_open_cluster(world, OPENS, shift_secs=SHIFT_SECS)
        for laptop in LAPTOPS:
            world.join_and_approve("open-1", laptop, addrs["open-1"], world.network_id,
                                   "--seed", addrs["open-1"], "--seed", addrs["open-5"], "--no-port-map")
            ids[laptop] = parse_status(world.owc(laptop, "status"))["peer"]
        names = {peer_id: name for name, peer_id in ids.items()}

        grown = wait_for_lists(world, EVERYONE, ranking_all(len(EVERYONE)),
                               "every peer works out one list with every peer ranked and three reliable",
                               timeout=10 * SHIFT_SECS)
        reliable = grown["open-1"]["reliable_peers"]
        self.assertEqual(set(grown["open-1"]["librarians"]), set(reliable))

        kept = names[reliable[0]]
        smaller = [kept, next(peer for peer in EVERYONE if ids[peer] not in reliable)]
        larger = [peer for peer in EVERYONE if peer not in smaller]
        world.cut(smaller, larger)

        time.sleep(SHIFT_SECS + 10)
        before = lists(world, smaller)
        wait_for_lists(world, larger, lambda held: one_list(held) and all(
            int(item["ranked"]) == len(larger) for item in held.values()),
            "the larger side works out a list without the smaller side", timeout=6 * SHIFT_SECS)
        time.sleep(SHIFT_SECS + 10)
        after = lists(world, smaller)
        for peer in smaller:
            self.assertEqual(after[peer]["fingerprint"], before[peer]["fingerprint"], peer)
            self.assertEqual(after[peer]["reliable_peers"], reliable, peer)
            self.assertEqual(int(after[peer]["ranked"]), len(EVERYONE), peer)
            self.assertGreater(int(after[peer]["shift"]), int(before[peer]["shift"]), peer)

        world.mend()
        wait_for_lists(world, EVERYONE, one_list, "both sides work out one list again", timeout=6 * SHIFT_SECS)
