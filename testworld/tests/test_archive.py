import gzip
import json

from testworld.world import World, WorldTest, run


class OriginalResponse(WorldTest):
    world = World(peers=1)

    def test_an_independent_reader_can_seek_to_the_original_gzip_body_and_repeated_headers(self):
        peer = "laptop-1"
        url = "http://size.test/terms"
        self.world.owc(peer, "crawl", url, "--limit", "1")
        self.world.owc(peer, "peer", "stop")
        output = run("docker", "exec", self.world.container(peer), "python3", "/opt/read_warc.py",
                     "/root/.local/share/owc/networks/owc-main/parts")
        metadata, request, response = [json.loads(line) for line in output.splitlines()]
        self.assertEqual([metadata["type"], request["type"], response["type"]], ["metadata", "request", "response"])
        self.assertLess(metadata["offset"], request["offset"])
        self.assertLess(request["offset"], response["offset"])
        self.assertTrue(response["id"])
        self.assertEqual(metadata["refers_to"], response["id"])
        self.assertEqual(request["concurrent_to"], response["id"])
        self.assertEqual(response["target"], url)
        headers = [(name.lower(), value) for name, value in response["headers"]]
        self.assertIn(("content-encoding", "gzip"), headers)
        self.assertEqual([value for name, value in headers if name == "set-cookie"], ["a=1", "b=2"])
        self.assertEqual(response["body"], "1f8b08000000000002ffb3c930b2734ecc4b4ecdc9492cc9cccfb3d1070a000026d0937415000000")
        self.assertEqual(gzip.decompress(bytes.fromhex(response["body"])), b"<h2>Cancellation</h2>")
