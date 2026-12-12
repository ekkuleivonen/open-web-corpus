import time

from testworld.world import CommandFailed, World, WorldTest


def parse_status(output):
    parsed = {}
    for line in output.splitlines():
        if line.startswith("open lines "):
            parsed["open_lines"] = [part.strip() for part in line[len("open lines "):].split(",") if part.strip()]
        elif line.startswith("connected peers "):
            parsed["connected"] = [part.split(" (member ")[0].strip() for part in line[len("connected peers "):].split(", ")]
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


def wait_for_easy_with_spare(world, ids, label, timeout=120.0):
    names = {peer_id: name for name, peer_id in ids.items()}
    deadline = time.monotonic() + timeout
    last = {}
    while time.monotonic() < deadline:
        last = parse_status(world.owc("laptop-1", "status"))
        lines = last.get("open_lines", [])
        if last.get("reach") == "easy" and len(lines) == 2 and set(lines) <= set(names):
            for peer_id, name in names.items():
                if peer_id in lines or peer_id in last.get("connected", []):
                    continue
                if last["peer"] not in parse_status(world.owc(name, "status")).get("connected", []):
                    return last, [names[line] for line in lines], name
        time.sleep(0.25)
    raise AssertionError(f"laptop-1 never satisfied {label}; last status: {last}")


def start_open_cluster(world, names, shift_secs=None):
    addrs = {name: f"/ip4/{world.peer_address(name)}/udp/4001/quic-v1" for name in names}
    ids = {}
    first = names[0]
    network_id = world.create_network(first, shift_secs=shift_secs)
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


class EasyPeerKeepsAndReplacesOpenLines(WorldTest):
    world = World(peers=1, open_peers=3, router="cgnat", auto_start=False)

    def test_easy_peer_announces_two_open_lines_and_replaces_stopped_open_peer(self):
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
    world = World(peers=1, open_peers=3, router="closed", auto_start=False)

    def test_small_message_and_direct_callback_survive_open_peer_stop(self):
        world = self.world
        addrs, ids = start_open_cluster(world, ["open-1", "open-2", "open-3"])

        world.join_and_approve("open-1", "laptop-1", addrs["open-1"], world.network_id, "--seed", addrs["open-1"], "--no-port-map")
        status, holders, asker = wait_for_easy_with_spare(
            world, ids, "easy with two open lines and an open peer it is not connected to"
        )
        laptop_id = status["peer"]
        holder = holders[0]

        world.send_message(asker, addrs[holder], laptop_id, "lease: example.test")
        inbox = world.take_messages("laptop-1")
        self.assertEqual(inbox, [{"from": ids[asker], "payload": "lease: example.test"}])

        world.callback(asker, addrs[holder], laptop_id)

        world.owc(holder, "peer", "stop")
        wait_for_status(
            world,
            "laptop-1",
            lambda s: ids[holder] not in s.get("open_lines", []),
            f"laptop-1 observes {holder} stopped",
        )

        world.send_direct(asker, laptop_id, "direct after holder stop")
        direct_inbox = world.take_messages("laptop-1")
        self.assertEqual(direct_inbox, [{"from": ids[asker], "payload": "direct after holder stop"}])


class EasyPeerRecoversAfterRouterAddressChange(WorldTest):
    world = World(peers=1, open_peers=3, router="closed", auto_start=False)

    def test_easy_peer_reestablishes_open_line_after_router_ip_change(self):
        world = self.world
        addrs, ids = start_open_cluster(world, ["open-1", "open-2", "open-3"])

        world.join_and_approve("open-1", "laptop-1", addrs["open-1"], world.network_id, "--seed", addrs["open-1"], "--no-port-map")
        before, holders, sender = wait_for_easy_with_spare(
            world, ids, "easy with two open lines and an open peer it is not connected to"
        )
        laptop_id = before["peer"]

        world.send_message(sender, addrs[holders[0]], laptop_id, "before ip change")
        self.assertEqual(
            world.take_messages("laptop-1"),
            [{"from": ids[sender], "payload": "before ip change"}],
        )

        world.change_router_outside_ip(21)

        deadline = time.monotonic() + 35.0
        delivered = False
        while time.monotonic() < deadline:
            for holder in holders:
                try:
                    world.send_message(sender, addrs[holder], laptop_id, "after ip change")
                except CommandFailed:
                    continue
                inbox = world.take_messages("laptop-1")
                if any(item["payload"] == "after ip change" for item in inbox):
                    delivered = True
                    break
            if delivered:
                break
            time.sleep(1.0)
        self.assertTrue(delivered, "laptop-1 never recovered its open line after router IP change")

        _, holders, asker = wait_for_easy_with_spare(
            world, ids, "easy again with two open lines and an open peer it is not connected to"
        )
        world.callback(asker, addrs[holders[0]], laptop_id)
        world.send_direct(asker, laptop_id, "direct after ip change")
        self.assertEqual(
            world.take_messages("laptop-1"),
            [{"from": ids[asker], "payload": "direct after ip change"}],
        )
