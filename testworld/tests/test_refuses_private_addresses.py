from testworld.world import CANARY_PORT, ROUTER, ROUTER_NAME, World, WorldTest


class RefusesPrivateAddresses(WorldTest):
    world = World(peers=1)

    def test_the_program_refuses_its_own_machine_and_its_own_router(self):
        world = self.world
        beside_the_peer = [f"http://127.0.0.1:{CANARY_PORT}/", f"http://[::1]:{CANARY_PORT}/"]
        on_the_router = [f"http://{world.router_address}/", f"http://{ROUTER_NAME}/"]
        for address in beside_the_peer + on_the_router:
            world.fetch_without_owc("laptop-1", address)
        reachable = world.canary_requests()
        self.assertEqual({service: len(requests) for service, requests in reachable.items()}, {"laptop-1": 2, ROUTER: 2})

        listed = [entry["address"] for entry in world.hosts()["private_addresses"]]
        not_refused = []
        for address in listed + on_the_router:
            printed = world.owc("laptop-1", "crawl", address)
            if not any(" refused " in line for line in printed.splitlines()):
                not_refused.append(printed)
        self.assertEqual((not_refused, world.canary_requests()), ([], reachable))
