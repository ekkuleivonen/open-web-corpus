import gzip
import json
import time

from testworld.world import World, WorldTest, run


class OriginalResponse(WorldTest):
    world = World(peers=1, open_peers=1, auto_start=False)

    def wait_for(self, field, area="archives"):
        deadline = time.monotonic() + 40
        while True:
            status = json.loads(self.world.owc("open-1", "status", "--json"))["peer"][area]
            if status and status[field] == 1:
                return status
            if time.monotonic() > deadline:
                self.fail(f"Missing {field}: {status}")
            time.sleep(0.5)

    def published(self, peer, query):
        deadline = time.monotonic() + 30
        while True:
            code, output = self.world.run_owc(peer, ["sql", query])
            if code == 0:
                return output.splitlines()[1:-1]
            self.assertTrue("incomplete" in output or "stale" in output, output)
            self.assertLess(time.monotonic(), deadline, output)
            time.sleep(0.5)

    def index_check(self, archive, outcome):
        deadline = time.monotonic() + 90
        while True:
            events = self.world.owc(archive, "logs", "--json", "--limit", "30")
            fields = (entry["fields"] for entry in json.loads(events)["entries"])
            if any(e["what"] == "index_check" and e["outcome"] == outcome for e in fields):
                break
            self.assertLess(time.monotonic(), deadline, events)
            time.sleep(0.5)

    def isolated(self, peer, query):
        code, output = self.world.run_owc(peer, ["sql", query])
        self.assertNotEqual(code, 0, output)
        self.assertIn("incomplete SQL coverage", output)

    def digest(self, peer, area):
        return run("docker", "exec", self.world.container(peer), "sh", "-c",
                   f"sha256sum /root/.local/share/owc/peer/{area}/*/*.warc.gz").split()[0]

    def test_an_independent_reader_can_seek_to_the_original_gzip_body_and_repeated_headers(self):
        peer = "laptop-1"
        url = "http://size.test/terms"
        self.world.owc("open-1", "network", "create", "--yes", "--max-age-seconds", "6")
        for _ in range(2):
            self.world.owc("open-1", "crawl", url, "--limit", "1")
        query = "SELECT count(DISTINCT crawl) AS n FROM captures"
        self.wait_for_count("open-1", query, 2)
        self.assertEqual(self.wait_for("open")["protected"], 0)
        self.assertEqual(self.wait_for("under_replicated")["open"], 0)
        progress = ("SELECT count(*) FROM crawls WHERE status='completed' AND archived=1 "
                    "AND indexed=1 AND capture_limit=1 AND finished_at IS NOT NULL")
        self.wait_for_count("open-1", progress, 2)
        captures = ("SELECT c.capture_id, c.url, c.crawl, r.status FROM crawls r JOIN captures c USING (crawl) "
                    "JOIN documents d USING (capture_id) WHERE c.site='size.test' AND d.text LIKE '%Cancellation%' "
                    "ORDER BY c.capture_id")
        expected = self.world.owc("open-1", "sql", captures).splitlines()[1:-1]
        self.assertEqual(len(expected), 2)
        self.assertTrue(all("completed" in row for row in expected))
        requests = self.world.requests()
        original = self.digest("open-1", "archive")
        ticket = self.world.owc("open-1", "network", "invite").strip()
        self.world.join(peer, ticket, "--no-start")
        run("docker", "exec", "-i", self.world.container(peer), "tee", "/root/.local/share/owc/peer/contribution.json",
            input='{"roles":["storage:archive","storage:index"]}')
        self.world.owc(peer, "peer", "start")
        self.assertEqual(self.wait_for("protected")["under_replicated"], 0)
        self.index_check(peer, "complete")
        self.assertEqual(self.published(peer, query)[0].strip(), "2")
        self.wait_for_count(peer, progress, 2)
        self.assertEqual(self.published(peer, captures), expected)
        self.assertEqual(self.published(peer, captures.replace("Cancellation", "Nonexistent")), [])
        self.world.owc("open-1", "peer", "stop")
        self.world.owc(peer, "peer", "stop")
        self.world.owc(peer, "peer", "start")
        self.isolated(peer, query)
        self.wait_for_count(peer, progress, 2)
        report = json.loads(self.world.owc(peer, "doctor", "--json"))
        self.assertEqual(report["problems"], [])
        self.assertEqual([(f["kind"], f["intact"]) for f in report["sealed"]], [("replica", True)])
        self.world.owc(peer, "peer", "stop")
        self.assertEqual(self.digest(peer, "replicas"), original)
        self.assertEqual(self.world.requests(), requests)
        output = run("docker", "exec", self.world.container(peer), "python3", "/opt/read_warc.py",
                     "/root/.local/share/owc/peer/replicas")
        records = [json.loads(line) for line in output.splitlines()]
        self.assertEqual(len(records), 6)
        self.assertNotEqual(records[2]["id"], records[5]["id"])
        for start in (0, 3):
            self.check_response(url, *records[start:start + 3])

    def test_a_sealed_parsed_copy_answers_without_a_warc_but_not_without_coverage(self):
        alice, bob = "open-1", "laptop-1"
        root = "/root/.local/share/owc/peer"
        self.world.owc(alice, "network", "create", "--yes", "--max-age-seconds", "6")
        for _ in range(2):
            self.world.owc(alice, "crawl", "http://size.test/terms", "--limit", "1")
        pending = self.wait_for("under_replicated", "parsed")
        self.assertEqual(pending["local_captures"], 2)
        query = ("SELECT c.capture_id,c.url,c.observed_at,c.peer,d.text,t.text "
                 "FROM captures c JOIN dom d USING(capture_id) JOIN documents t USING(capture_id) "
                 "WHERE c.site='size.test' AND d.name='h2' ORDER BY c.observed_at")
        expected = self.world.owc(alice, "sql", query).splitlines()[1:-1]
        self.assertEqual(len(expected), 2)
        self.assertTrue(all("<h2>Cancellation</h2>" in row for row in expected))
        requests = self.world.requests()
        ticket = self.world.owc(alice, "network", "invite").strip()
        self.world.join(bob, ticket, "--no-start")
        run("docker", "exec", "-i", self.world.container(bob), "tee", f"{root}/contribution.json",
            input='{"roles":["storage:index","compute:sql"]}')
        self.world.owc(bob, "peer", "start")
        self.assertEqual(self.wait_for("protected", "parsed")["ready_copies"], 2)
        self.assertEqual(self.wait_for("under_replicated")["protected"], 0)
        self.assertEqual(self.published(bob, query), expected)
        self.assertEqual(self.published(bob, query.replace("'h2'", "'h3'")), [])
        self.world.owc(alice, "peer", "stop")
        self.world.owc(bob, "peer", "stop")
        self.world.cut([bob], without_server=[bob])
        self.world.owc(bob, "peer", "start")
        self.isolated(bob, query)
        self.assertFalse(run("docker", "exec", self.world.container(bob), "find", root, "-name", "*.warc.gz"))
        self.assertEqual(self.world.requests(), requests)

    def test_the_home_peer_queries_before_the_archive_peer_seals_and_replicates(self):
        a, b = "laptop-1", "open-1"
        url = "http://size.test/terms"
        root = "/root/.local/share/owc/peer"
        self.world.owc(b, "network", "create", "--yes", "--max-age-seconds", "20")
        ticket = self.world.owc(b, "network", "invite").strip()
        self.world.join(a, ticket, "--no-start")
        run("docker", "exec", "-i", self.world.container(a), "tee", f"{root}/contribution.json", input='{"roles":["compute:sql","storage:index"]}')
        self.world.owc(a, "peer", "start")
        deadline = time.monotonic() + 30
        while True:
            peer = json.loads(self.world.owc(a, "status", "--json"))["peer"]
            if any(peer["neighbours"].values()):
                break
            self.assertLess(time.monotonic(), deadline, "No archive contribution")
            time.sleep(0.5)
        self.world.owc(a, "crawl", url, "--limit", "1")
        query = "SELECT d.text FROM captures c JOIN dom d USING (capture_id) WHERE d.name = 'h2'"
        for peer in (a, b):
            rows = self.published(peer, query)
            self.assertEqual([row.strip() for row in rows], ["Cancellation"])
        self.assertEqual(self.wait_for("open")["protected"], 0)
        run("docker", "exec", self.world.container(a), "test", "!", "-e", f"{root}/archive")
        requests = self.world.requests()
        self.assertEqual(len(requests), 1)
        self.world.owc(a, "peer", "stop")
        report = json.loads(self.world.owc(b, "doctor", "--json"))
        self.assertEqual((report["captures"], report["problems"]), (1, []))
        self.world.owc(b, "peer", "stop")
        output = run("docker", "exec", self.world.container(b), "python3", "/opt/read_warc.py", f"{root}/archive")
        self.check_response(url, *(json.loads(line) for line in output.splitlines()))
        self.world.owc(b, "peer", "start")
        self.wait_for("under_replicated")
        self.world.owc(a, "peer", "start")
        run("docker", "exec", self.world.container(a), "rm", f"{root}/contribution.json")
        self.wait_for("protected")
        self.assertEqual(self.digest(a, "replicas"), self.digest(b, "archive"))
        self.assertEqual(self.world.requests(), requests)

    def test_sealed_repair_after_the_fetcher_and_site_are_gone(self):
        archive, fetcher = "open-1", "laptop-1"
        root = "/root/.local/share/owc/peer"
        self.world.owc(archive, "network", "create", "--yes", "--no-start", "--max-age-seconds", "2")
        run("docker", "exec", "-i", self.world.container(archive), "tee", f"{root}/contribution.json", input='{"roles":["storage:archive"]}')
        self.world.owc(archive, "peer", "start")
        ticket = self.world.owc(archive, "network", "invite").strip()
        self.world.join(fetcher, ticket, "--no-start")
        run("docker", "exec", "-i", self.world.container(fetcher), "tee", f"{root}/contribution.json", input='{"roles":["storage:index"],"cpu_millicores":0}')
        self.world.owc(fetcher, "peer", "start")
        deadline = time.monotonic() + 40
        while True:
            peer = json.loads(self.world.owc(fetcher, "status", "--json"))["peer"]
            if any(peer["neighbours"].values()):
                break
            self.assertLess(time.monotonic(), deadline, "No archive contribution")
            time.sleep(0.5)
        self.world.owc(fetcher, "crawl", "http://size.test/terms", "--limit", "1")
        archived = [e["capture_id"] for e in self.world.events_on(fetcher)
                    if e["what"] == "archive" and e["outcome"] == "confirmed"]
        self.assertEqual(len(archived), 1)
        self.world.owc(fetcher, "peer", "stop")
        self.world.cut([archive], without_server=[archive])
        requests = self.world.requests()
        self.assertEqual(len(requests), 1)
        query = "SELECT c.capture_id, c.peer, d.text FROM captures c JOIN dom d USING (capture_id) WHERE d.name = 'h2'"
        self.index_check(archive, "pending")
        self.isolated(archive, query)
        self.world.owc(archive, "peer", "stop")
        run("docker", "exec", self.world.container(archive), "rm", f"{root}/contribution.json")
        self.world.owc(archive, "peer", "start")
        self.index_check(archive, "complete")
        repaired = [e["capture_id"] for e in self.world.events_on(archive)
                    if e["what"] == "index_repair" and e["outcome"] == "accepted"]
        self.assertEqual(repaired, archived)
        self.isolated(archive, query)
        self.world.mend()
        self.world.owc(fetcher, "peer", "start")
        rows = self.published(archive, query)
        self.assertEqual([r.split() for r in rows], [[archived[0], peer["peerId"], "Cancellation"]])
        self.assertEqual(self.world.requests(), requests)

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
