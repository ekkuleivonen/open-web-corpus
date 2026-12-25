import csv
import gzip
import hashlib
import io
import json
import tempfile
import unittest
from pathlib import Path

from scripts import data_centres

FIELDS = ["ip_version", "start_ip", "end_ip", "core_verdict", *data_centres.EVIDENCE]


def row(first, last, verdict="hosting", evidence="cdn"):
    family = "6" if ":" in first else "4"
    return dict.fromkeys(FIELDS, "0") | {
        "ip_version": family, "start_ip": first, "end_ip": last, "core_verdict": verdict,
    } | ({evidence: "1"} if evidence else {})


V6 = row("2001:db8::", "2001:db8:0:ffff:ffff:ffff:ffff:ffff")


class DataCentres(unittest.TestCase):
    def test_only_hosting_with_evidence_is_kept_and_touching_ranges_become_one(self):
        tables = data_centres.reduce([
            row("1.0.0.0", "1.0.0.255"),
            row("1.0.1.0", "1.0.1.255", evidence="bad_asn"),
            row("1.0.2.0", "1.0.2.255", evidence=None),
            row("1.0.3.0", "1.0.3.255", verdict="residential_isp"),
            row("1.0.4.0", "1.0.4.255", evidence="datacenter_range"),
            V6,
        ])
        self.assertEqual(tables["4"], [bytes(ip) for ip in ([1, 0, 0, 0], [1, 0, 2, 0], [1, 0, 4, 0], [1, 0, 5, 0])])
        self.assertEqual(tables["6"], [bytes.fromhex("20010db800000000"), bytes.fromhex("20010db800010000")])

    def test_the_checked_in_tables_match_their_recorded_hashes(self):
        pin = json.loads((data_centres.FOLDER / "release.json").read_text())
        for name in ("ipv4.bin", "ipv6.bin"):
            table = (data_centres.FOLDER / name).read_bytes()
            self.assertEqual(hashlib.sha256(table).hexdigest(), pin["tables"][name], name)

    def test_ranges_that_cannot_be_searched_are_refused(self):
        for rows in (
            [row("1.0.1.0", "1.0.1.255"), row("1.0.0.0", "1.0.0.255")],
            [row("1.0.0.0", "1.0.1.255"), row("1.0.1.0", "1.0.2.255")],
            [row("1.0.1.0", "1.0.0.255")],
            [row("2001:db8::", "2001:db8::ff")],
            [row("1.0.0.0", "1.0.0.255") | {"ip_version": "6"}],
            [],
        ):
            with self.assertRaises(ValueError):
                data_centres.reduce([*rows, V6] if rows else rows)

    def test_a_download_that_does_not_match_its_pin_replaces_nothing(self):
        text = io.StringIO()
        table = csv.DictWriter(text, FIELDS)
        table.writeheader()
        table.writerows([row("1.0.0.0", "1.0.0.255"), V6])
        data = gzip.compress(text.getvalue().encode())
        pin = {"release": "v1", "sha256": hashlib.sha256(data).hexdigest(), "licences": {}}
        with tempfile.TemporaryDirectory() as folder:
            folder = Path(folder)
            data_centres.write(folder, pin, data)
            before = {path.name: path.read_bytes() for path in folder.iterdir()}
            self.assertEqual(before["ipv4.bin"], bytes([1, 0, 0, 0, 1, 0, 1, 0]))
            with self.assertRaisesRegex(ValueError, "pinned hash"):
                data_centres.write(folder, pin, data + b"x")
            self.assertEqual({path.name: path.read_bytes() for path in folder.iterdir()}, before)

    def test_new_terms_stop_a_move_to_another_release(self):
        pin = {"release": "v1", "sha256": "old", "licences": {"routes": "a", "lists": "b"}}
        manifest = {
            "sources": [{"id": "routes", "license_sha256": "a"}, {"id": "lists", "license_sha256": "b"}],
            "files": [{"name": "openasn.csv.gz", "sha256": "new"}],
        }
        self.assertEqual(data_centres.choose(pin, "v2", manifest), pin | {"release": "v2", "sha256": "new"})
        manifest["sources"][1]["license_sha256"] = "c"
        with self.assertRaisesRegex(ValueError, "changed: lists"):
            data_centres.choose(pin, "v2", manifest)


if __name__ == "__main__":
    unittest.main()
