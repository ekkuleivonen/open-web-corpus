import gzip
import json
import time

from testworld.world import World, WorldTest, run


class OriginalResponse(WorldTest):
    world = World(peers=1, auto_start=False)

    def test_an_independent_reader_can_seek_to_the_original_gzip_body_and_repeated_headers(self):
        peer = "laptop-1"
        url = "http://size.test/terms"
        self.world.owc(peer, "network", "create", "--yes", "--max-age-seconds", "6")
        for _ in range(2):
            self.world.owc(peer, "crawl", url, "--limit", "1")
        self.wait_for_count(peer, "SELECT count(DISTINCT capture_id) FROM captures", 2)
        requests = self.world.requests()
        deadline = time.monotonic() + 30
        while True:
            report = json.loads(self.world.owc(peer, "doctor", "--json"))
            self.assertEqual(report["problems"], [])
            if report["sealed"]:
                break
            self.assertLess(time.monotonic(), deadline, report)
            time.sleep(0.5)
        self.assertEqual([(f["kind"], f["intact"]) for f in report["sealed"]], [("archive", True)])
        self.world.owc(peer, "peer", "stop")
        self.assertEqual(self.world.requests(), requests)
        output = run("docker", "exec", self.world.container(peer), "python3", "/opt/read_warc.py",
                     "/root/.local/share/owc/peer/archive")
        records = [json.loads(line) for line in output.splitlines()]
        self.assertEqual(len(records), 10)
        for index in (0, 4, 5, 9):
            self.assertEqual(records[index]["content_type"], "application/vnd.owc.want+cbor")
        records = [record for record in records if record["content_type"] != "application/vnd.owc.want+cbor"]
        self.assertNotEqual(records[2]["id"], records[5]["id"])
        for start in (0, 3):
            self.check_response(url, *records[start:start + 3])

    def check_response(self, url, metadata, request, response):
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
