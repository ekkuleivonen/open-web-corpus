import time

from testworld.tests.test_kill_and_start_again import connected
from testworld.tests.test_open_lines import parse_status, start_open_cluster, wait_for_status
from testworld.world import CommandFailed, World, WorldTest

MENDED_WITHIN = 60.0


def neighbours(status):
    return {part.strip() for part in status.get("neighbours", "").split(",") if part.strip()}


def announcements(status):
    count, _, fingerprint = status.get("announcements", "0 fingerprint ").split(" ")
    return int(count), fingerprint


def statuses(world, peers):
    return {peer: parse_status(world.owc(peer, "status")) for peer in peers}


def wait_for_all(world, peers, predicate, label, timeout):
    deadline = time.monotonic() + timeout
    last = {}
    while time.monotonic() < deadline:
        last = statuses(world, peers)
        if predicate(last):
            return last
        time.sleep(0.5)
    raise AssertionError(f"never {label}; last statuses: {last}")


def hold_the_same(count):
    def check(all_statuses):
        held = {announcements(status) for status in all_statuses.values()}
        return len(held) == 1 and next(iter(held))[0] == count
    return check


class Neighbours(WorldTest):
    world = World(peers=2, open_peers=4, routers=["closed", "closed"], auto_start=False)

    def test_after_a_cut_is_mended_both_sides_hold_the_same_announcements_and_are_neighbours_again(self):
        world = self.world
        opens = ["open-1", "open-2", "open-3", "open-4"]
        addrs, ids = start_open_cluster(world, opens)
        for laptop in ["laptop-1", "laptop-2"]:
            world.join_and_approve("open-1", laptop, addrs["open-1"], world.network_id,
                                   "--seed", addrs["open-1"], "--seed", addrs["open-3"], "--no-port-map")
        everyone = [*opens, "laptop-1", "laptop-2"]
        wait_for_all(world, everyone, hold_the_same(len(everyone)), "every peer holds every announcement", 60.0)

        side_a, side_b = ["open-1", "open-2", "laptop-1"], ["open-3", "open-4", "laptop-2"]
        other_side = {ids["open-3"], ids["open-4"]}
        world.cut(side_a, side_b)
        wait_for_status(world, "open-1", lambda s: not neighbours(s) & other_side, "open-1 loses the other side")
        world.owc("laptop-1", "peer", "offer", "--cores", "4")
        changed = wait_for_status(world, "laptop-1",
                                  lambda s: announcements(s) != announcements(parse_status(world.owc("open-3", "status"))),
                                  "laptop-1 signs a new announcement")
        self.assertEqual(announcements(changed)[0], len(everyone))

        world.mend()
        mended = time.monotonic()
        wait_for_all(world, everyone, hold_the_same(len(everyone)),
                     "both sides hold the same announcements again", MENDED_WITHIN)
        wait_for_status(world, "open-1", lambda s: neighbours(s) & other_side,
                        "open-1 has a neighbour across the old cut", timeout=MENDED_WITHIN - (time.monotonic() - mended))
        wait_for_status(world, "open-3", lambda s: neighbours(s) & {ids["open-1"], ids["open-2"]},
                        "open-3 has a neighbour across the old cut", timeout=MENDED_WITHIN - (time.monotonic() - mended))


class KilledPeerCatchesUp(WorldTest):
    world = World(peers=0, open_peers=3, auto_start=False)

    def test_a_peer_killed_and_started_again_catches_up_on_what_changed_while_it_was_gone(self):
        world = self.world
        opens = ["open-1", "open-2", "open-3"]
        start_open_cluster(world, opens)
        wait_for_all(world, opens, hold_the_same(3), "every peer holds every announcement", 60.0)

        world.kill_peer("open-3")
        before = announcements(parse_status(world.owc("open-2", "status")))
        world.owc("open-1", "peer", "offer", "--cores", "4")
        wait_for_status(world, "open-2", lambda s: announcements(s) != before, "open-2 holds open-1's new announcement")
        world.start_again("open-3")
        wait_for_all(world, opens, hold_the_same(3), "open-3 catches up", 30.0)


class ChangedAddress(WorldTest):
    world = World(peers=1, open_peers=2, router="upnp", auto_start=False)

    def test_a_peer_whose_router_gets_a_new_address_is_reached_again_by_its_peer_id(self):
        world = self.world
        addrs, ids = start_open_cluster(world, ["open-1", "open-2"])
        world.join_and_approve("open-1", "laptop-1", addrs["open-1"], world.network_id,
                               "--seed", addrs["open-1"], "--seed", addrs["open-2"])
        old_ip = world.router_outside
        laptop = wait_for_status(world, "laptop-1",
                                 lambda s: s.get("reach") == "open" and old_ip in s.get("external", ""),
                                 "laptop-1 open on its router's address")["peer"]
        wait_for_all(world, ["laptop-1", "open-1", "open-2"], hold_the_same(3),
                     "every peer holds every announcement", 30.0)

        world.cut(["laptop-1"], ["open-2"])
        wait_for_status(world, "open-2", lambda s: laptop not in connected(s), "open-2 loses laptop-1")
        new_ip = world.change_router_outside_ip(21)
        world.reboot_router(keep_upnp=True)
        wait_for_status(world, "laptop-1",
                        lambda s: s.get("reach") == "open" and new_ip in s.get("external", ""),
                        "laptop-1 open on the new address", timeout=60.0)
        deadline = time.monotonic() + 10.0
        while not any(line["what"] == "announcement_signed" and new_ip in line.get("addresses", "")
                      for line in world.diary("laptop-1")):
            self.assertLess(time.monotonic(), deadline, "laptop-1 signed no announcement on its new address")
            time.sleep(0.2)
        changed = time.monotonic()
        wait_for_all(world, ["laptop-1", "open-1", "open-2"], hold_the_same(3),
                     "open-1 and open-2 hold laptop-1's new announcement", 30.0)
        newest = [line for line in world.diary("laptop-1") if line["what"] == "announcement_signed"][-1]
        self.assertIn(new_ip, newest["addresses"])
        print(f"others held the new address {time.monotonic() - changed:.1f}s after it was signed")

        world.mend()
        deadline = time.monotonic() + 20.0
        while True:
            try:
                world.reach("open-2", laptop)
                break
            except CommandFailed:
                if time.monotonic() > deadline:
                    raise
                time.sleep(1.0)
        self.assertIn(laptop, connected(parse_status(world.owc("open-2", "status"))))
