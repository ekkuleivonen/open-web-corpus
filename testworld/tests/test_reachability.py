import time

from testworld.world import World, WorldTest


def parse_status(output):
    parsed = {}
    for line in output.splitlines():
        if line.startswith("open lines "):
            parsed["open_lines"] = [part.strip() for part in line[len("open lines "):].split(",") if part.strip()]
        elif line.startswith("holding lines "):
            parsed["holding_lines"] = int(line[len("holding lines "):].strip())
        elif " " in line:
            key, value = line.split(" ", 1)
            parsed[key] = value
    return parsed


def wait_for_status(world, peer, predicate, label, timeout=45.0):
    deadline = time.monotonic() + timeout
    last = {}
    while time.monotonic() < deadline:
        last = parse_status(world.owc(peer, "status"))
        if predicate(last):
            return last
        time.sleep(0.3)
    raise AssertionError(f"{peer} never satisfied {label}; last status: {last}")


def start_open_cluster(world, names):
    addrs = {name: f"/ip4/{world.peer_address(name)}/udp/4001/quic-v1" for name in names}
    ids = {}
    first = names[0]
    network_id = world.create_network(first)
    world.start_peer(
        first,
        "--listen", "/ip4/0.0.0.0/udp/4001/quic-v1",
        "--seed", addrs[names[1 % len(names)]],
        "--no-port-map",
    )
    for index, name in enumerate(names[1:], start=1):
        seed_peer = names[(index + 1) % len(names)]
        world.join_and_approve(
            first,
            name,
            addrs[first],
            network_id,
            "--listen", "/ip4/0.0.0.0/udp/4001/quic-v1",
            "--seed", addrs[first],
            "--seed", addrs[seed_peer],
            "--no-port-map",
        )
    for name in names:
        status = wait_for_status(world, name, lambda s: s.get("reach") == "open", f"{name} open", timeout=25.0)
        ids[name] = status["peer"]
    world.network_id = network_id
    return addrs, ids


def wait_for_find_lines(world, querier, via, target, predicate, label, timeout=15.0):
    deadline = time.monotonic() + timeout
    last = {}
    while time.monotonic() < deadline:
        last = world.find_lines(querier, via, target)
        if predicate(last):
            return last
        time.sleep(0.3)
    raise AssertionError(f"find_lines never satisfied {label}; last: {last}")


class EasyNatClassifiesAndAnnounces(WorldTest):
    world = World(peers=1, open_peers=2, router="closed", auto_start=False)

    def test_closed_router_with_two_observers_classifies_easy_and_announces(self):
        world = self.world
        addrs, ids = start_open_cluster(world, ["open-1", "open-2"])

        world.join_and_approve(
            "open-1",
            "laptop-1",
            addrs["open-1"],
            world.network_id,
            "--seed", addrs["open-1"],
            "--seed", addrs["open-2"],
            "--no-port-map",
        )
        status = wait_for_status(
            world,
            "laptop-1",
            lambda s: s.get("reach") == "easy" and len(s.get("open_lines", [])) == 2,
            "laptop-1 easy with 2 open lines",
            timeout=25.0,
        )
        laptop_id = status["peer"]

        found = wait_for_find_lines(
            world,
            "open-2",
            addrs["open-1"],
            laptop_id,
            lambda r: r.get("reach") == "easy" and len(r.get("holders", [])) == 2,
            "find_lines reports easy with 2 holders",
        )
        self.assertEqual(found["reach"], "easy")
        self.assertEqual({h["peer_id"] for h in found["holders"]}, {ids["open-1"], ids["open-2"]})


class HardNatClassifiesAndAnnounces(WorldTest):
    world = World(peers=1, open_peers=2, router="symmetric", auto_start=False)

    def test_symmetric_router_with_two_observers_classifies_hard_and_announces(self):
        world = self.world
        addrs, ids = start_open_cluster(world, ["open-1", "open-2"])

        world.join_and_approve(
            "open-1",
            "laptop-1",
            addrs["open-1"],
            world.network_id,
            "--seed", addrs["open-1"],
            "--seed", addrs["open-2"],
            "--no-port-map",
        )
        status = wait_for_status(
            world,
            "laptop-1",
            lambda s: s.get("reach") == "hard" and len(s.get("open_lines", [])) == 2,
            "laptop-1 hard with 2 open lines",
            timeout=25.0,
        )
        laptop_id = status["peer"]
        self.assertIn("hard NAT", status.get("hint", ""), status)

        found = wait_for_find_lines(
            world,
            "open-2",
            addrs["open-1"],
            laptop_id,
            lambda r: r.get("reach") == "hard" and len(r.get("holders", [])) == 2,
            "find_lines reports hard with 2 holders",
        )
        self.assertEqual(found["reach"], "hard")
        self.assertEqual({h["peer_id"] for h in found["holders"]}, {ids["open-1"], ids["open-2"]})


class RouterRebootWithoutUpnpDemotesAndFailsOverChild(WorldTest):
    world = World(peers=1, open_peers=4, router="upnp", auto_start=False)

    def test_reboot_without_upnp_withdraws_open_fails_over_child_and_classifies_easy(self):
        world = self.world
        addrs, ids = start_open_cluster(world, ["open-1", "open-2"])
        open4_addr = f"/ip4/{world.peer_address('open-4')}/udp/4001/quic-v1"

        world.join_and_approve(
            "open-1",
            "laptop-1",
            addrs["open-1"],
            world.network_id,
            "--seed", addrs["open-1"],
            "--seed", addrs["open-2"],
        )
        open_status = wait_for_status(
            world,
            "laptop-1",
            lambda s: s.get("reach") == "open",
            "laptop-1 open via UPnP",
            timeout=25.0,
        )
        laptop_id = open_status["peer"]
        laptop_ext = open_status["external"].split(", ")[0]

        world.block_inbound("open-3")
        world.join_and_approve(
            "open-1",
            "open-3",
            addrs["open-1"],
            world.network_id,
            "--seed", laptop_ext,
            "--seed", addrs["open-1"],
            "--seed", open4_addr,
            "--no-port-map",
        )
        wait_for_status(
            world,
            "open-3",
            lambda s: set(s.get("open_lines", [])) == {laptop_id, ids["open-1"]},
            "open-3 holds open lines on laptop-1 and open-1",
            timeout=25.0,
        )

        world.join_and_approve(
            "open-1",
            "open-4",
            addrs["open-1"],
            world.network_id,
            "--listen", "/ip4/0.0.0.0/udp/4001/quic-v1",
            "--seed", addrs["open-1"],
            "--no-port-map",
        )
        open4_id = wait_for_status(
            world,
            "open-4",
            lambda s: s.get("reach") == "open",
            "open-4 open",
            timeout=25.0,
        )["peer"]

        world.reboot_router(keep_upnp=False)

        demoted = wait_for_status(
            world,
            "laptop-1",
            lambda s: s.get("reach") == "easy"
            and len(s.get("open_lines", [])) == 2
            and set(s.get("open_lines", [])) <= {ids["open-1"], ids["open-2"], open4_id},
            "laptop-1 demoted to easy with 2 open lines",
            timeout=50.0,
        )
        self.assertNotIn("external", demoted)

        child_after = wait_for_status(
            world,
            "open-3",
            lambda s: laptop_id not in s.get("open_lines", [])
            and set(s.get("open_lines", [])) == {ids["open-1"], open4_id},
            "open-3 failed over away from laptop-1 to open-1 and open-4",
            timeout=30.0,
        )
        self.assertEqual(set(child_after["open_lines"]), {ids["open-1"], open4_id})

        holder_addrs = {ids["open-1"]: addrs["open-1"], ids["open-2"]: addrs["open-2"], open4_id: open4_addr}
        found = wait_for_find_lines(
            world,
            "open-3",
            holder_addrs[sorted(demoted["open_lines"])[0]],
            laptop_id,
            lambda r: r.get("reach") == "easy" and len(r.get("holders", [])) == 2,
            "find_lines reports laptop-1 as easy",
        )
        self.assertEqual(found["reach"], "easy")


class RouterRebootWithUpnpRecoversOpenAndUnmaps(WorldTest):
    world = World(peers=1, open_peers=2, router="upnp", auto_start=False)

    def test_reboot_with_upnp_withdraws_opens_temporary_lines_recovers_open_and_unmaps(self):
        world = self.world
        addrs, _ = start_open_cluster(world, ["open-1", "open-2"])

        world.join_and_approve(
            "open-1",
            "laptop-1",
            addrs["open-1"],
            world.network_id,
            "--seed", addrs["open-1"],
            "--seed", addrs["open-2"],
        )
        wait_for_status(
            world,
            "laptop-1",
            lambda s: s.get("reach") == "open",
            "laptop-1 initially open via UPnP",
            timeout=25.0,
        )
        self.assertTrue(world.router_mappings())

        world.reboot_router(keep_upnp=True)
        self.assertEqual(world.router_mappings(), [])

        wait_for_status(
            world,
            "laptop-1",
            lambda s: s.get("reach") != "open" and len(s.get("open_lines", [])) >= 1,
            "laptop-1 withdraws stale open and opens temporary lines",
            timeout=50.0,
        )

        recovered = wait_for_status(
            world,
            "laptop-1",
            lambda s: s.get("reach") == "open" and not s.get("open_lines"),
            "laptop-1 remaps UPnP, recovers open, and drops temporary lines",
            timeout=45.0,
        )
        self.assertIn("external", recovered)
        self.assertTrue(world.router_mappings())

        world.owc("laptop-1", "peer", "stop")
        self.assertEqual(world.router_mappings(), [])
