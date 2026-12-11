from testworld.tests.test_kill_and_start_again import connected
from testworld.tests.test_open_lines import start_open_cluster, wait_for_status
from testworld.world import CommandFailed, World, WorldTest


class Cut(WorldTest):
    world = World(peers=2, open_peers=2, routers=["closed", "closed"], auto_start=False)

    def lines_are(self, laptop, holders, label):
        return wait_for_status(self.world, laptop, lambda s: set(s.get("open_lines", [])) == holders, label)

    def test_a_cut_splits_the_peers_in_two_and_mending_joins_them_again(self):
        world = self.world
        addrs, ids = start_open_cluster(world, ["open-1", "open-2"])
        laptops = {}
        for laptop in ["laptop-1", "laptop-2"]:
            world.join_and_approve("open-1", laptop, addrs["open-1"], world.network_id,
                                   "--seed", addrs["open-1"], "--seed", addrs["open-2"], "--no-port-map")
            laptops[laptop] = self.lines_are(laptop, set(ids.values()), f"{laptop} holds lines with both open peers")["peer"]

        world.cut(["open-1", "laptop-1"], ["open-2", "laptop-2"])
        self.lines_are("laptop-1", {ids["open-1"]}, "laptop-1 keeps only its line with open-1")
        self.lines_are("laptop-2", {ids["open-2"]}, "laptop-2 keeps only its line with open-2")
        wait_for_status(world, "open-1", lambda s: ids["open-2"] not in connected(s), "open-1 loses open-2")
        with self.assertRaises(CommandFailed):
            world.send_message("open-2", addrs["open-1"], laptops["laptop-1"], "other side")
        for peer in ["laptop-1", "laptop-2", "open-1", "open-2"]:
            world.fetch_without_owc(peer, f"http://{world.server_address}/")

        world.cut(["laptop-1"], without_server=["laptop-1"])
        with self.assertRaises(CommandFailed):
            world.fetch_without_owc("laptop-1", f"http://{world.server_address}/")
        world.fetch_without_owc("laptop-2", f"http://{world.server_address}/")

        world.mend()
        for laptop in laptops:
            self.lines_are(laptop, set(ids.values()), f"{laptop} holds lines with both open peers again")
