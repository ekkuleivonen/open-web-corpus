import time

from testworld.world import CommandFailed, World, WorldTest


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


def wait_for_status(world, peer, predicate, label, timeout=25.0):
    deadline = time.monotonic() + timeout
    last = {}
    while time.monotonic() < deadline:
        last = parse_status(world.owc(peer, "status"))
        if predicate(last):
            return last
        time.sleep(0.25)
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
        status = wait_for_status(world, name, lambda s: s.get("reach") == "open", f"{name} open")
        ids[name] = status["peer"]
    world.network_id = network_id
    return addrs, ids


class ClosedPeerKeepsAndReplacesOpenLines(WorldTest):
    world = World(peers=1, open_peers=3, router="cgnat", auto_start=False)

    def test_closed_peer_announces_two_open_lines_and_replaces_stopped_open_peer(self):
        world = self.world
        addrs, ids = start_open_cluster(world, ["open-1", "open-2", "open-3"])
        id_to_name = {peer_id: name for name, peer_id in ids.items()}

        world.join_and_approve(
            "open-1",
            "laptop-1",
            addrs["open-1"],
            world.network_id,
            "--seed", addrs["open-1"],
            "--seed", addrs["open-2"],
            "--seed", addrs["open-3"],
        )
        initial = wait_for_status(
            world,
            "laptop-1",
            lambda s: s.get("reach") == "easy" and len(s.get("open_lines", [])) == 2,
            "easy peer with 2 open lines",
        )
        laptop_id = initial["peer"]
        first_pair = list(initial["open_lines"])
        dropped_id = first_pair[0]
        surviving_id = first_pair[1]
        dropped_name = id_to_name[dropped_id]
        surviving_name = id_to_name[surviving_id]
        spare_name = next(n for n in ("open-1", "open-2", "open-3") if n not in (dropped_name, surviving_name))
        spare_id = ids[spare_name]

        deadline = time.monotonic() + 10.0
        found = {}
        while time.monotonic() < deadline:
            found = world.find_lines(spare_name, addrs[surviving_name], laptop_id)
            if len(found.get("holders", [])) == 2:
                break
            time.sleep(0.25)
        self.assertEqual(found.get("reach"), "easy", found)
        self.assertEqual({entry["peer_id"] for entry in found["holders"]}, {dropped_id, surviving_id}, found)

        world.owc(dropped_name, "peer", "stop")

        replaced = wait_for_status(
            world,
            "laptop-1",
            lambda s: set(s.get("open_lines", [])) == {surviving_id, spare_id},
            f"open lines replaced with {surviving_name} and {spare_name}",
        )
        self.assertEqual(set(replaced["open_lines"]), {surviving_id, spare_id})

        deadline = time.monotonic() + 10.0
        found_after = {}
        while time.monotonic() < deadline:
            found_after = world.find_lines(spare_name, addrs[surviving_name], laptop_id)
            if {entry["peer_id"] for entry in found_after.get("holders", [])} == {surviving_id, spare_id}:
                break
            time.sleep(0.25)
        self.assertEqual(found_after.get("reach"), "easy", found_after)
        self.assertEqual({entry["peer_id"] for entry in found_after["holders"]}, {surviving_id, spare_id}, found_after)


class SmallMessageAndDirectCallbackSurviveHolderStop(WorldTest):
    world = World(peers=1, open_peers=2, router="closed", auto_start=False)

    def test_small_message_and_direct_callback_survive_open_peer_stop(self):
        world = self.world
        addrs, ids = start_open_cluster(world, ["open-1", "open-2"])

        world.join_and_approve("open-1", "laptop-1", addrs["open-1"], world.network_id, "--seed", addrs["open-1"], "--no-port-map")
        status = wait_for_status(
            world,
            "laptop-1",
            lambda s: s.get("reach") == "easy" and set(s.get("open_lines", [])) == set(ids.values()),
            "laptop-1 easy with open lines on open-1 and open-2",
        )
        laptop_id = status["peer"]

        world.send_message("open-2", addrs["open-1"], laptop_id, "lease: example.test")
        inbox = world.take_messages("laptop-1")
        self.assertEqual(inbox, [{"from": ids["open-2"], "payload": "lease: example.test"}])

        world.callback("open-2", addrs["open-1"], laptop_id)

        world.owc("open-1", "peer", "stop")
        wait_for_status(
            world,
            "laptop-1",
            lambda s: ids["open-1"] not in s.get("open_lines", []),
            "laptop-1 observes open-1 stopped",
        )

        world.send_direct("open-2", laptop_id, "direct after holder stop")
        direct_inbox = world.take_messages("laptop-1")
        self.assertEqual(direct_inbox, [{"from": ids["open-2"], "payload": "direct after holder stop"}])


class EasyPeerRecoversAfterRouterAddressChange(WorldTest):
    world = World(peers=1, open_peers=2, router="closed", auto_start=False)

    def test_easy_peer_reestablishes_open_line_after_router_ip_change(self):
        world = self.world
        addrs, ids = start_open_cluster(world, ["open-1", "open-2"])

        world.join_and_approve("open-1", "laptop-1", addrs["open-1"], world.network_id, "--seed", addrs["open-1"], "--no-port-map")
        before = wait_for_status(
            world,
            "laptop-1",
            lambda s: s.get("reach") == "easy" and set(s.get("open_lines", [])) == set(ids.values()),
            "laptop-1 easy with open lines on open-1 and open-2",
        )
        laptop_id = before["peer"]

        world.send_message("open-2", addrs["open-1"], laptop_id, "before ip change")
        self.assertEqual(
            world.take_messages("laptop-1"),
            [{"from": ids["open-2"], "payload": "before ip change"}],
        )

        world.change_router_outside_ip(21)

        deadline = time.monotonic() + 35.0
        delivered = False
        while time.monotonic() < deadline:
            try:
                world.send_message("open-2", addrs["open-1"], laptop_id, "after ip change")
                inbox = world.take_messages("laptop-1")
                if any(item["payload"] == "after ip change" for item in inbox):
                    delivered = True
                    break
            except CommandFailed:
                pass
            time.sleep(1.0)
        self.assertTrue(delivered, "laptop-1 never recovered its open line after router IP change")

        wait_for_status(
            world,
            "laptop-1",
            lambda s: s.get("reach") == "easy" and set(s.get("open_lines", [])) == set(ids.values()),
            "laptop-1 easy again with open lines on open-1 and open-2",
        )
        world.callback("open-2", addrs["open-1"], laptop_id)
        world.send_direct("open-2", laptop_id, "direct after ip change")
        self.assertEqual(
            world.take_messages("laptop-1"),
            [{"from": ids["open-2"], "payload": "direct after ip change"}],
        )
