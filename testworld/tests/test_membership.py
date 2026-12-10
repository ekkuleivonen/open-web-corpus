import time

from testworld.world import CommandFailed, World, WorldTest, run


def parse_kv(output):
    parsed = {}
    for line in output.splitlines():
        if " = " in line:
            key, value = line.split(" = ", 1)
            parsed[key.strip()] = value.strip()
    return parsed


def wait_until(fn, label, timeout=20.0):
    deadline = time.monotonic() + timeout
    last = None
    while time.monotonic() < deadline:
        last = fn()
        if last:
            return last
        time.sleep(0.25)
    raise AssertionError(f"timed out waiting for {label}; last={last!r}")


class MembershipLifecycleAcrossRouters(WorldTest):
    world = World(peers=2, open_peers=2, router="closed", auto_start=False)

    def test_join_approval_record_edits_roles_foreign_rejection_and_removal(self):
        world = self.world
        network_id = world.create_network("open-1")
        world.start_peer("open-1", "--listen", "/ip4/0.0.0.0/udp/4001/quic-v1", "--no-port-map")
        seed = f"/ip4/{world.peer_address('open-1')}/udp/4001/quic-v1"

        laptop1_member = world.join_network("laptop-1", seed, network_id, note="hello from laptop 1")
        world.start_peer("laptop-1", "--no-port-map")

        wait_until(
            lambda: laptop1_member in world.owc("open-1", "member", "requests"),
            "open-1 receives laptop-1 access request",
        )
        requests_text = world.owc("open-1", "member", "requests")
        self.assertIn("hello from laptop 1", requests_text)
        self.assertIn("role pending", world.owc("laptop-1", "status"))
        self.assertIn("peers 0", world.owc("open-1", "status"))

        world.owc("open-1", "member", "approve", laptop1_member)
        wait_until(
            lambda: "role member" in world.owc("laptop-1", "status")
            and "peers 1" in world.owc("open-1", "status"),
            "laptop-1 receives pass and connects",
        )
        open1_status = world.owc("open-1", "status")
        self.assertIn(f"(member {laptop1_member})", open1_status)

        run(
            "docker",
            "exec",
            "--interactive",
            world.container("open-1"),
            "sh",
            "-c",
            "cat > /tmp/edit.txt",
            input="name = lab-renamed\ncopies = 2\n",
        )
        world.owc("open-1", "network", "edit", "--file", "/tmp/edit.txt", "--yes")

        wait_until(
            lambda: parse_kv(world.owc("laptop-1", "network", "show")).get("version") == "2",
            "laptop-1 receives network record version 2",
        )
        shown = parse_kv(world.owc("laptop-1", "network", "show"))
        self.assertEqual(shown.get("name"), "lab-renamed")
        self.assertEqual(shown.get("copies"), "2")

        world.create_network("open-2")
        world.start_peer("open-2", "--seed", seed, "--no-port-map")
        time.sleep(2.0)
        self.assertIn("peers 0", world.owc("open-2", "status"))
        self.assertIn("peers 1", world.owc("open-1", "status"))

        world.owc("open-1", "member", "make-admin", laptop1_member)
        world.owc("open-1", "member", "make-owner", laptop1_member)
        world.owc("open-1", "member", "step-down")
        wait_until(
            lambda: "role owner" in world.owc("laptop-1", "status"),
            "laptop-1 sees itself as owner",
        )
        self.assertIn("role admin", world.owc("open-1", "status"))
        with self.assertRaises(CommandFailed):
            world.owc("laptop-1", "member", "step-down")

        laptop2_member = world.join_and_approve("open-1", "laptop-2", seed, network_id, "--no-port-map")
        wait_until(
            lambda: f"(member {laptop2_member})" in world.owc("open-1", "status"),
            "laptop-2 connects to open-1",
        )
        world.owc("open-1", "member", "remove", laptop2_member)
        wait_until(
            lambda: f"(member {laptop2_member})" not in world.owc("open-1", "status"),
            "open-1 evicts laptop-2",
        )
        wait_until(
            lambda: "role removed" in world.owc("laptop-2", "status"),
            "laptop-2 marks itself removed",
            timeout=25.0,
        )
