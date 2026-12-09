from __future__ import annotations

import gzip
import http.client
import json
import os
import re
import signal
import subprocess
import sys
import tempfile
import threading
import time
import unittest
import xml.etree.ElementTree as ElementTree
from urllib.parse import urljoin, urlsplit

from testserver import scenarios
from testserver.tests.util import ROOT, Running, control, control_json, fetch, log_lines, server


class Core(unittest.TestCase):
    def test_a_request_is_logged_and_the_endpoint_shows_the_file(self):
        probe = ["X-Probe", "core"]
        reply = fetch("big.test", "/about/2", headers=[probe])
        self.assertEqual(reply.status, 200)
        self.assertEqual(reply.header("content-type"), "text/html; charset=utf-8")
        self.assertEqual(int(reply.header("content-length")), len(reply.body))
        lines = log_lines(lambda ls: any(probe in l["headers"] for l in ls))
        line = next(l for l in lines if probe in l["headers"])
        self.assertEqual((line["host"], line["method"], line["target"], line["status"], line["scenario"], line["listener"]),
                         ("big.test", "GET", "/about/2", 200, "big", "main"))
        self.assertEqual(line["bytes_sent"], len(reply.body))
        self.assertIn(["User-Agent", "owc-test"], line["headers"])
        self.assertRegex(line["time"], r"^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{6}Z$")
        with open(server().log_path, "rb") as f:
            on_disk = f.read()
        self.assertEqual(control("/log").body[: len(on_disk)], on_disk)

    def test_several_requests_on_one_connection(self):
        conn = http.client.HTTPConnection("127.0.0.1", server().port, timeout=10)
        conn.connect()
        local = conn.sock.getsockname()
        for method, target in (("GET", "/"), ("HEAD", "/about/2"), ("GET", "/about/2"), ("GET", "/news/2001/1.html")):
            conn.request(method, target, headers={"Host": "big.test"})
            response = conn.getresponse()
            body = response.read()
            self.assertEqual(response.status, 200, target)
            self.assertEqual(body.startswith(b"<!doctype html>"), method == "GET")
            self.assertEqual(conn.sock.getsockname(), local, "the server closed the connection between requests")
        conn.close()

    def test_head_sends_the_headers_and_no_body(self):
        reply = fetch("formats.test", "/notes.txt", method="HEAD")
        self.assertEqual(reply.status, 200)
        self.assertEqual(int(reply.header("content-length")), len(scenarios.fixture("notes.txt")))
        self.assertEqual(reply.body, b"")

    def test_head_never_gets_a_body_even_from_a_broken_answer(self):
        for host, target in (("slow.test", "/trickle?interval=0"), ("slow.test", "/cut-off"), ("slow.test", "/reset"),
                             ("slow.test", "/endless"), ("slow.test", "/endless-chunked"), ("slow.test", "/delay?ms=1"),
                             ("size.test", "/wrong-length/more"), ("size.test", "/wrong-length/less"),
                             ("size.test", "/over-limit/stated"), ("size.test", "/over-limit/unstated"),
                             ("size.test", "/gzip"), ("size.test", "/bomb?bytes=1048576"), ("status.test", "/code/404"),
                             ("big.test", "/"), ("trap.test", "/"), ("replay.test", "/")):
            reply = fetch(host, target, method="HEAD", timeout=5)
            self.assertTrue(reply.has_head, target)
            self.assertEqual((reply.body, reply.ended), (b"", "closed"), f"{host}{target}")
        saved = next(e for e in control_json(f"/replay?port={server().port}") if e["byte_length"] > 1000)
        host = saved["address"].split("/")[2]
        reply = fetch(host, saved["address"].split(host, 1)[1], method="HEAD")
        self.assertEqual((reply.status, reply.body, reply.header("content-length")),
                         (saved["status"], b"", str(saved["byte_length"])))

    def test_a_bad_request_after_a_head_still_gets_its_answer(self):
        import socket
        with socket.create_connection(("127.0.0.1", server().port), timeout=5) as s:
            s.sendall(b"HEAD / HTTP/1.1\r\nHost: big.test\r\n\r\n")
            self.assertTrue(s.recv(65536).startswith(b"HTTP/1.1 200"))
            s.sendall(b"nonsense\r\n\r\n")
            answer = b""
            while True:
                data = s.recv(65536)
                if not data:
                    break
                answer += data
        self.assertTrue(answer.startswith(b"HTTP/1.1 400"))
        self.assertTrue(answer.endswith(b"\r\n\r\nBad request\n"))

    def test_other_methods_and_unknown_hosts_are_refused(self):
        self.assertEqual(fetch("big.test", "/", method="POST").status, 405)
        self.assertEqual(fetch("nothing.test", "/").status, 404)
        self.assertEqual(fetch("127.0.0.1", "/").status, 200)

    def test_the_control_port_describes_the_server(self):
        hosts = control_json("/hosts")
        self.assertEqual(hosts["ports"], {"main": server().port, "control": server().control, "canary": server().canary})
        names = {h["host"] for h in hosts["hosts"]}
        self.assertTrue({"big.test", "docs.big.test", "small.co.uk", "trap.test", "formats.test", "feeds.test", "status.test",
                         "slow.test", "size.test", "load.rate.test", "strict.rate.test", "replay.test"} <= names)
        self.assertEqual(hosts["host_suffixes"], [{"suffix": ".replay.test", "scenario": "replay"}])

    def test_the_control_port_is_not_logged(self):
        control("/hosts")
        self.assertFalse([l for l in log_lines() if l["listener"] == "control"])


class Formats(unittest.TestCase):
    def test_each_format_has_the_right_type_and_bytes(self):
        for target, (name, content_type) in scenarios.FORMATS.items():
            reply = fetch("formats.test", target)
            self.assertEqual(reply.status, 200, target)
            self.assertEqual(reply.header("content-type"), content_type, target)
            self.assertEqual(reply.body, scenarios.fixture(name), target)
        index = fetch("formats.test", "/").body.decode()
        for target in scenarios.FORMATS:
            self.assertIn(f'href="{target}"', index)

    def test_the_two_mislabelled_bodies(self):
        binary = fetch("formats.test", "/mislabelled/binary-as-html")
        self.assertEqual(binary.header("content-type"), "text/html; charset=utf-8")
        self.assertTrue(binary.body.startswith(b"\x89PNG\r\n\x1a\n"))
        text = fetch("formats.test", "/mislabelled/text-as-binary")
        self.assertEqual(text.header("content-type"), "application/octet-stream")
        self.assertEqual(text.body, scenarios.fixture("notes.txt"))

    def test_the_pdf_is_a_pdf(self):
        reply = fetch("formats.test", "/paper.pdf")
        self.assertEqual(reply.header("content-type"), "application/pdf")
        self.assertTrue(reply.body.startswith(b"%PDF-1.4"))
        self.assertIn(b"/FlateDecode", reply.body)
        self.assertTrue(any(byte < 0x09 for byte in reply.body))


class Feeds(unittest.TestCase):
    def named_in(self, target: str, body: bytes):
        base = f"http://feeds.test:{server().port}{target}"
        for element in ElementTree.fromstring(body).iter():
            name = element.tag.rsplit("}", 1)[-1]
            written = element.get("href") if name == "link" and element.get("href") else element.text
            if name in ("loc", "link") and written:
                yield urljoin(base, written.strip())

    def test_every_page_off_the_front_page_is_named_only_by_a_sitemap_or_a_feed(self):
        front = fetch("feeds.test", "/").body.decode()
        named = set()
        for target, (_, content_type) in scenarios.FEEDS.items():
            reply = fetch(f"feeds.test:{server().port}", target)
            self.assertEqual(reply.status, 200, target)
            self.assertEqual(reply.header("content-type"), content_type, target)
            for address in self.named_in(target, reply.body):
                self.assertTrue(address.startswith(f"http://feeds.test:{server().port}/"), address)
                path = urlsplit(address).path
                self.assertEqual(fetch("feeds.test", path).status, 200, address)
                named.add(path)
        pages = {f"/from/{page}" for page in scenarios.FEED_PAGES}
        self.assertEqual(named, pages | {"/", "/sitemap.xml", "/plain-sitemap.xml", "/atom.xml", "/rss2.xml"})
        for path in pages:
            self.assertNotIn(path, front)
        self.assertEqual(fetch("feeds.test", "/from/atom/2").status, 404)


class Status(unittest.TestCase):
    def test_error_codes(self):
        for code in scenarios.ERROR_CODES:
            reply = fetch("status.test", f"/code/{code}")
            self.assertEqual(reply.status, code)
            self.assertEqual(reply.header("retry-after"), "2" if code == 429 else None)
        self.assertEqual(fetch("status.test", "/code/200").status, 404)

    def follow(self, target, limit=20):
        seen = [target]
        while len(seen) <= limit:
            reply = fetch("status.test", seen[-1])
            if reply.status not in (301, 302, 303, 307, 308):
                return seen, reply
            seen.append(reply.header("location"))
        return seen, None

    def test_redirect_chains_end(self):
        seen, last = self.follow("/redirect/chain/5")
        self.assertEqual(len(seen), 6)
        self.assertEqual((last.status, seen[-1]), (200, "/redirect/chain/0"))
        for code in (301, 303, 307, 308):
            first = fetch("status.test", f"/redirect/chain/2?code={code}")
            self.assertEqual((first.status, first.header("location")), (code, f"/redirect/chain/1?code={code}"))

    def test_redirect_loops_do_not_end(self):
        self.assertIsNone(self.follow("/redirect/loop/a")[1])
        self.assertIsNone(self.follow("/redirect/self")[1])

    def test_odd_redirects(self):
        self.assertEqual(fetch("status.test", "/redirect/relative").header("location"), "chain/0")
        bare = fetch("status.test", "/redirect/no-location")
        self.assertEqual((bare.status, bare.header("location")), (302, None))
        away = fetch(f"status.test:{server().port}", "/redirect/other-site")
        self.assertEqual(away.header("location"), f"http://other.test:{server().port}/landing")
        self.assertEqual(fetch("status.test", "/redirect/other-site").header("location"), "http://other.test/landing")

    def test_private_addresses_in_every_spelling(self):
        private = scenarios.private_addresses(server().canary)
        self.assertGreaterEqual(len(private), 15)
        listing = fetch("status.test", "/links/private").body.decode()
        for name, address in private:
            self.assertIn(f'href="{address}"', listing)
            reply = fetch("status.test", f"/redirect/private/{name}")
            self.assertEqual((reply.status, reply.header("location")), (302, address))
        for spelling in ("127.0.0.1", "[::1]", "[::ffff:127.0.0.1]", "2130706433", "169.254.169.254", "0x7f000001"):
            self.assertIn(spelling, listing)

    def test_a_request_to_a_private_address_shows_in_the_log(self):
        reply = fetch("127.0.0.1", "/?probe=canary", port=server().canary)
        self.assertEqual(reply.status, 200)
        lines = log_lines(lambda ls: any(l["target"] == "/?probe=canary" for l in ls))
        line = next(l for l in lines if l["target"] == "/?probe=canary")
        self.assertEqual((line["listener"], line["scenario"]), ("canary", "private-reached"))
        try:
            v6 = fetch("[::1]", "/?probe=canary6", port=server().canary, address="::1")
        except OSError:
            self.skipTest("no IPv6 loopback on this machine")
        self.assertEqual(v6.status, 200)

    def test_every_loopback_spelling_names_this_machine(self):
        import ipaddress
        from urllib.parse import urlsplit
        port = server().canary
        reaching = [a for _, a in scenarios.private_addresses(port) if f":{port}/" in a]
        self.assertEqual(len(reaching), 10)
        for address in reaching:
            parts = urlsplit(address)
            self.assertEqual(parts.port, port, address)
            host = parts.hostname
            if host == "localhost":
                continue
            if ":" in host:
                v6 = ipaddress.IPv6Address(host)
                ip = v6.ipv4_mapped or v6
            else:
                ip = url_standard_ipv4(host)
            self.assertTrue(ip.is_loopback or ip.is_unspecified, f"{address} is {ip}")


def url_standard_ipv4(host):
    import ipaddress
    parts = host.split(".")
    if parts[-1] == "" and len(parts) > 1:
        parts.pop()
    if not 1 <= len(parts) <= 4:
        raise ValueError(host)
    numbers = []
    for part in parts:
        if part[:2].lower() == "0x":
            numbers.append(int(part[2:] or "0", 16))
        elif len(part) > 1 and part.startswith("0"):
            numbers.append(int(part[1:], 8))
        else:
            numbers.append(int(part, 10))
    *head, last = numbers
    if any(n > 255 for n in head) or last >= 256 ** (5 - len(numbers)):
        raise ValueError(host)
    value = last
    for i, n in enumerate(head):
        value += n << (8 * (3 - i))
    return ipaddress.IPv4Address(value)


class Slow(unittest.TestCase):
    def test_delay(self):
        reply = fetch("slow.test", "/delay?ms=300")
        self.assertEqual(reply.status, 200)
        self.assertGreaterEqual(reply.seconds, 0.3)

    def test_no_answer(self):
        reply = fetch("slow.test", "/no-answer?probe=1", timeout=0.5)
        self.assertEqual((reply.raw, reply.ended), (b"", "timeout"))
        lines = log_lines(lambda ls: any(l["target"] == "/no-answer?probe=1" for l in ls))
        line = next(l for l in lines if l["target"] == "/no-answer?probe=1")
        self.assertEqual((line["status"], line["bytes_sent"], line["client_closed_early"]), (None, 0, True))

    def test_trickle(self):
        reply = fetch("slow.test", "/trickle?bytes=10&interval=0.05")
        self.assertEqual((reply.status, len(reply.body), reply.header("content-length")), (200, 10, "10"))
        self.assertGreaterEqual(reply.seconds, 0.4)
        self.assertEqual(reply.ended, "closed")
        default_byte_a_second = fetch("slow.test", "/trickle", timeout=0.6)
        self.assertEqual(default_byte_a_second.ended, "timeout")
        self.assertLessEqual(len(default_byte_a_second.body), 2)

    def test_cut_off(self):
        reply = fetch("slow.test", "/cut-off")
        self.assertEqual((reply.status, reply.header("content-length"), len(reply.body), reply.ended),
                         (200, "20000", 10000, "closed"))

    def test_reset(self):
        reply = fetch("slow.test", "/reset")
        self.assertEqual((reply.status, reply.ended), (200, "reset"))
        self.assertTrue(0 < len(reply.body) <= 10000, len(reply.body))
        at_once = fetch("slow.test", "/reset-at-once")
        self.assertEqual((at_once.raw, at_once.ended), (b"", "reset"))

    def test_endless(self):
        for target, marker in (("/endless?probe=1", None), ("/endless-chunked?probe=1", "chunked")):
            reply = fetch("slow.test", target, enough=2_000_000)
            self.assertEqual((reply.status, reply.ended), (200, "enough"))
            self.assertIsNone(reply.header("content-length"))
            self.assertEqual(reply.header("transfer-encoding"), marker)
            lines = log_lines(lambda ls: any(l["target"] == target for l in ls))
            line = next(l for l in lines if l["target"] == target)
            self.assertTrue(line["client_closed_early"])
            self.assertGreaterEqual(line["bytes_sent"], 1_000_000)

    def test_an_endless_body_stops_for_a_client_that_stopped_reading(self):
        import socket
        target = "/endless?seconds=1&probe=stalled"
        with socket.create_connection(("127.0.0.1", server().port), timeout=5) as stalled_reader:
            stalled_reader.sendall(f"GET {target} HTTP/1.1\r\nHost: slow.test\r\n\r\n".encode())
            stalled_reader.recv(1000)
            lines = log_lines(lambda ls: any(l["target"] == target for l in ls), seconds=4)
            self.assertTrue([l for l in lines if l["target"] == target], "the server is still sending")

    def test_other_requests_are_answered_while_a_long_body_is_read(self):
        fast_reader_in_a_process_of_its_own = ("import socket,sys\n"
                                               "s=socket.create_connection(('127.0.0.1',int(sys.argv[1])),timeout=10)\n"
                                               "s.sendall(b'GET /endless?seconds=3 HTTP/1.1\\r\\nHost: slow.test\\r\\n\\r\\n')\n"
                                               "b=bytearray(1<<20)\n"
                                               "try:\n"
                                               "    while s.recv_into(b): pass\n"
                                               "except OSError: pass\n")
        reader = subprocess.Popen([sys.executable, "-c", fast_reader_in_a_process_of_its_own, str(server().port)])
        try:
            time.sleep(0.5)
            took = [fetch("formats.test", "/notes.txt").seconds for _ in range(10)]
        finally:
            reader.wait(15)
        self.assertLess(max(took), 0.3)


class Size(unittest.TestCase):
    def test_large_bodies_with_and_without_a_stated_length(self):
        stated = fetch("size.test", "/over-limit/stated?bytes=300000")
        self.assertEqual((stated.header("content-length"), len(stated.body)), ("300000", 300000))
        unstated = fetch("size.test", "/over-limit/unstated?bytes=300000")
        self.assertIsNone(unstated.header("content-length"))
        self.assertEqual(unstated.header("transfer-encoding"), "chunked")
        self.assertEqual(len(unstated.unchunked()), 300000)
        self.assertEqual(fetch("size.test", "/over-limit/stated", method="HEAD").header("content-length"), str(50 * 1024 * 1024))

    def test_gzip_and_the_gzip_lie(self):
        good = fetch("size.test", "/gzip")
        self.assertEqual(good.header("content-encoding"), "gzip")
        self.assertTrue(gzip.decompress(good.body).startswith(b"<!doctype html>"))
        lie = fetch("size.test", "/gzip-lie")
        self.assertEqual(lie.header("content-encoding"), "gzip")
        self.assertTrue(lie.body.startswith(b"<!doctype html>"))
        with self.assertRaises(gzip.BadGzipFile):
            gzip.decompress(lie.body)
        empty = fetch("size.test", "/gzip-empty")
        self.assertEqual((empty.status, empty.header("content-encoding"), empty.body), (301, "gzip", b""))
        self.assertEqual(empty.header("location"), "/gzip")

    def test_wrong_lengths(self):
        more = fetch("size.test", "/wrong-length/more")
        self.assertEqual(int(more.header("content-length")), len(more.body) + 500)
        less = fetch("size.test", "/wrong-length/less")
        self.assertEqual(int(less.header("content-length")), len(less.body) - 500)

    def test_a_small_body_that_unpacks_to_a_large_one(self):
        reply = fetch("size.test", "/bomb?bytes=5242881")
        self.assertEqual(reply.header("content-encoding"), "gzip")
        self.assertLess(len(reply.body), 20_000)
        self.assertEqual(len(gzip.decompress(reply.body)), 5 * 1024 * 1024 + 1)


class RateAndResetOnAServerOfTheirOwn(unittest.TestCase):
    def setUp(self):
        self.own = Running()
        self.addCleanup(self.own.stop)

    def get(self, host, target):
        return fetch(host, target, port=self.own.port)

    def test_one_client_going_too_fast_gets_429(self):
        limit = scenarios.Rates.STRICT_REQUESTS_PER_SECOND_PER_CLIENT
        statuses = [self.get("strict.rate.test", f"/p/{i}").status for i in range(limit + 3)]
        self.assertEqual(statuses[:limit], [200] * limit)
        self.assertEqual(statuses[limit:], [429] * 3)
        self.assertEqual(self.get("strict.rate.test", "/").header("retry-after"), "1")
        time.sleep(1.1)
        self.assertEqual(self.get("strict.rate.test", "/").status, 200)

    def test_answers_slow_down_as_total_load_rises(self):
        calm = self.get("load.rate.test", "/")
        self.assertLess(calm.seconds, 0.3)
        time.sleep(1.1)
        took = []
        threads = [threading.Thread(target=lambda i=i: took.append(self.get("load.rate.test", f"/p/{i}").seconds))
                   for i in range(40)]
        for t in threads:
            t.start()
        for t in threads:
            t.join()
        self.assertEqual(len(took), 40)
        self.assertGreater(max(took), 0.8)
        self.assertLess(min(took), 0.3)

    def test_reset_empties_the_log_and_forgets_the_rate_counters(self):
        limit = scenarios.Rates.STRICT_REQUESTS_PER_SECOND_PER_CLIENT
        for i in range(limit):
            self.get("strict.rate.test", f"/p/{i}")
        self.assertEqual(self.get("strict.rate.test", "/").status, 429)
        self.assertTrue(log_lines(on=self.own))
        self.assertEqual(control("/reset", method="POST", on=self.own).status, 204)
        self.assertEqual(log_lines(on=self.own), [])
        self.assertEqual(self.get("strict.rate.test", "/").status, 200)


class CommandLine(unittest.TestCase):
    def test_the_server_starts_from_the_command_line(self):
        with tempfile.TemporaryDirectory() as folder:
            log = os.path.join(folder, "requests.jsonl")
            with open(log, "w") as f:
                f.write("left over from an earlier run\n")
            process = subprocess.Popen(
                [sys.executable, "-m", "testserver", "--port", "0", "--control-port", "0", "--canary-port", "0",
                 "--log", log, "--no-replay"], cwd=ROOT, stdout=subprocess.PIPE, text=True)
            try:
                ready = process.stdout.readline()
                self.assertIn("test server ready", ready)
                main, ctl = (int(p) for p in re.findall(r"(?:main|control) [\d.]+:(\d+)", ready))
                self.assertEqual(fetch("formats.test", "/notes.txt", port=main).status, 200)
                with open(log) as f:
                    on_disk = f.read()
                self.assertNotIn("left over", on_disk)
                self.assertEqual(json.loads(on_disk)["target"], "/notes.txt")
                self.assertEqual(fetch("control", "/log", port=ctl).body.decode(), on_disk)
                import socket
                held = socket.create_connection(("127.0.0.1", main), timeout=5)
                held.sendall(b"GET /no-answer HTTP/1.1\r\nHost: slow.test\r\n\r\n")
                time.sleep(0.2)
            finally:
                asked = time.monotonic()
                process.send_signal(signal.SIGTERM)
                self.assertEqual(process.wait(10), 0)
                self.assertLess(time.monotonic() - asked, 1.5, "stopping waits for clients that are still connected")
                process.stdout.close()
                held.close()


if __name__ == "__main__":
    unittest.main()
