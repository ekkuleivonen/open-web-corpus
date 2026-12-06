"""Batch 001 unpacks and replays, and each response matches its line in the manifest."""
from __future__ import annotations

import hashlib
import json
import tarfile
import unittest
from urllib.parse import urlsplit

from testserver.core import encode_header
from testserver.tests.util import BATCH, control_json, fetch, server

LEFT_OUT = {"content-length", "transfer-encoding", "connection", "keep-alive", "alt-svc"}


def manifest():
    with tarfile.open(BATCH, "r:gz") as tar:
        return [json.loads(line) for line in tar.extractfile("batch-001/manifest.jsonl").read().decode().splitlines() if line]


def as_sent(value: str) -> str:
    return encode_header(value).decode("latin-1").strip()


class ReplayBatch(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.rows = {row["id"]: row for row in manifest()}
        cls.listing = control_json(f"/replay?port={server().port}")

    def test_every_saved_response_is_listed_once(self):
        self.assertEqual(len(self.listing), len(self.rows))
        self.assertEqual({e["id"] for e in self.listing}, set(self.rows))
        self.assertEqual(len({e["address"] for e in self.listing}), len(self.listing))
        for entry in self.listing:
            self.assertTrue(urlsplit(entry["address"]).hostname.endswith(".replay.test"))

    def test_each_response_matches_its_line_in_the_manifest(self):
        addresses = {e["address"] for e in self.listing}
        for entry in self.listing:
            row = self.rows[entry["id"]]
            parts = urlsplit(entry["address"])
            target = entry["address"].split(parts.netloc, 1)[1]
            reply = fetch(parts.netloc, target, timeout=30)
            where = f'{entry["id"]} {row["requested_url"]}'
            self.assertEqual(reply.status, row["status"], where)
            # the bytes
            if row.get("body_file"):
                self.assertEqual(hashlib.sha256(reply.body).hexdigest(), row["sha256"], where)
                self.assertEqual(len(reply.body), row["byte_length"], where)
            else:
                self.assertEqual(reply.body, b"", where)
            # the headers: the saved ones, in the saved order, apart from the few a replay must change
            decoded = bool(row.get("body_decoded"))
            saved = [(n, as_sent(v)) for n, v in row["response_headers"]
                     if n.lower() not in LEFT_OUT and not (decoded and n.lower() == "content-encoding")]
            got = [(n, v) for n, v in reply.headers]
            self.assertEqual(got[-1], ("Content-Length", str(len(reply.body))), where)
            got = got[:-1]
            self.assertEqual([n for n, _ in got], [n for n, _ in saved], where)
            for (name, value), (_, was) in zip(got, saved):
                if name.lower() != "location":
                    self.assertEqual(value, was, f"{where} {name}")
                    continue
                # a redirect stays inside the test server
                self.assertTrue(urlsplit(value).hostname.endswith(".replay.test"), f"{where} {value}")
                self.assertEqual(urlsplit(value).port, server().port, where)
                if row.get("redirects_to"):
                    target_row = self.rows[row["redirects_to"]]
                    self.assertIn(value.split("#")[0], addresses, where)
                    landed = next(e for e in self.listing if e["address"] == value.split("#")[0])
                    self.assertEqual(landed["id"], target_row["id"], where)

    def test_a_response_can_be_asked_for_by_id(self):
        entry = next(e for e in self.listing if e["status"] == 200 and e["sha256"])
        parts = urlsplit(entry["by_id"])
        reply = fetch(parts.netloc, parts.path)
        self.assertEqual(hashlib.sha256(reply.body).hexdigest(), entry["sha256"])
        self.assertEqual(fetch("replay.test", "/r/batch-001/nothing").status, 404)

    def test_the_index_links_to_every_response(self):
        index = fetch(f"replay.test:{server().port}", "/").body.decode()
        self.assertEqual(index.count("<tr><td>batch-001/"), len(self.rows))

    def test_an_address_that_was_not_saved_is_not_found(self):
        self.assertEqual(fetch("en.wikipedia.org.replay.test", "/wiki/Not_in_the_batch").status, 404)

    def test_real_mistakes_are_replayed_as_they_were(self):
        mislabelled = [e for e in self.listing if "mislabelled-type" in e["tags"] and e["status"] == 200]
        self.assertGreaterEqual(len(mislabelled), 5)
        for entry in mislabelled:
            parts = urlsplit(entry["address"])
            reply = fetch(parts.netloc, entry["address"].split(parts.netloc, 1)[1])
            declared = (reply.header("content-type") or "").split(";")[0].strip().lower()
            self.assertEqual(declared, entry["declared_media_type"], entry["original"])
        missing = [e for e in self.listing if "no-content-type" in e["tags"]]
        for entry in missing:
            parts = urlsplit(entry["address"])
            reply = fetch(parts.netloc, entry["address"].split(parts.netloc, 1)[1])
            self.assertIsNone(reply.header("content-type"), entry["original"])


if __name__ == "__main__":
    unittest.main()
