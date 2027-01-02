from __future__ import annotations

import asyncio
import gzip
import hashlib
import os
import random
import time
import zlib
from collections import defaultdict, deque

from .core import Response
from .gen import escape

FIXTURES = os.path.join(os.path.dirname(__file__), "fixtures")
HTML = "text/html; charset=utf-8"
TEXT = "text/plain; charset=utf-8"


def fixture(name: str) -> bytes:
    with open(os.path.join(FIXTURES, name), "rb") as f:
        return f.read()


def page(title: str, links=(), text: str = "") -> bytes:
    items = "\n".join(f'<li><a href="{escape(href)}">{escape(label)}</a></li>' for href, label in links)
    body = f"<p>{escape(text)}</p>\n" if text else ""
    lst = f"<ul>\n{items}\n</ul>\n" if items else ""
    return (f'<!doctype html>\n<html lang="en">\n<head>\n<meta charset="utf-8">\n<title>{escape(title)}</title>\n</head>\n'
            f"<body>\n<h1>{escape(title)}</h1>\n{body}{lst}</body>\n</html>\n").encode()


def not_found(request) -> Response:
    return Response(404, body=page("Not found", text=f"No page at {request.target} on {request.host}."), content_type=HTML)


FORMATS = {
    "/page.html": ("page.html", HTML),
    "/data.xml": ("data.xml", "application/xml"),
    "/data.json": ("data.json", "application/json"),
    "/data.csv": ("data.csv", "text/csv; charset=utf-8"),
    "/data.tsv": ("data.tsv", "text/tab-separated-values; charset=utf-8"),
    "/drawing.svg": ("drawing.svg", "image/svg+xml"),
    "/notes.txt": ("notes.txt", TEXT),
    "/robots.txt": ("robots.txt", TEXT),
    "/paper.pdf": ("paper.pdf", "application/pdf"),
    "/mislabelled/binary-as-html": ("pixel.png", HTML),
    "/mislabelled/text-as-binary": ("notes.txt", "application/octet-stream"),
    "/mislabelled/csv-as-text.csv": ("data.csv", TEXT),
}


async def formats(request, conn):
    if request.target == "/":
        return Response(body=page("Formats", [(path, path) for path in FORMATS],
                                  "One small file per format. The last three are mislabelled on purpose."), content_type=HTML)
    entry = FORMATS.get(request.target)
    if entry is None:
        return not_found(request)
    return Response(body=fixture(entry[0]), content_type=entry[1])


FEED_PAGES = ("sitemap/1", "sitemap/2", "plain-sitemap/1", "atom/1", "rss2/1", "rss1/1")
XML_HEAD = '<?xml version="1.0" encoding="UTF-8"?>\n'
SITEMAP_NAMESPACE = "http://www.sitemaps.org/schemas/sitemap/0.9"


def sitemap_index(origin: str) -> str:
    return (f'{XML_HEAD}<sitemapindex xmlns="{SITEMAP_NAMESPACE}">\n'
            f"<sitemap><loc>{origin}/sitemap.xml</loc></sitemap>\n"
            f"<sitemap><loc>{origin}/plain-sitemap.xml</loc></sitemap>\n</sitemapindex>\n")


def sitemap(origin: str) -> str:
    return (f'{XML_HEAD}<urlset xmlns="{SITEMAP_NAMESPACE}">\n'
            f"<url><loc>{origin}/from/sitemap/1</loc><lastmod>2026-12-01</lastmod></url>\n"
            f"<url><loc>\n  {origin}/from/sitemap/2\n</loc></url>\n</urlset>\n")


def plain_sitemap(origin: str) -> str:
    return f"{XML_HEAD}<urlset>\n<url><loc><![CDATA[{origin}/from/plain-sitemap/1]]></loc></url>\n</urlset>\n"


def atom(origin: str) -> str:
    return (f'{XML_HEAD}<feed xmlns="http://www.w3.org/2005/Atom">\n<title>Feeds</title>\n'
            '<link rel="self" href="/atom.xml"/>\n<link rel="alternate" href="/"/>\n'
            '<entry><title>One</title><link href="from/atom/1"/></entry>\n</feed>\n')


def rss2(origin: str) -> str:
    return (f'{XML_HEAD}<rss version="2.0" xmlns:atom="http://www.w3.org/2005/Atom"><channel>\n'
            f"<title>Feeds</title><link>{origin}/</link>\n"
            f'<atom:link rel="self" href="{origin}/rss2.xml"/>\n'
            f"<item><title>One</title><link>{origin}/from/rss2/1</link></item>\n</channel></rss>\n")


def rss1(origin: str) -> str:
    return (f'{XML_HEAD}<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" '
            'xmlns="http://purl.org/rss/1.0/">\n'
            f"<channel><title>Feeds</title><link>{origin}/</link></channel>\n"
            f"<item><title>One</title><link>{origin}/from/rss1/1</link></item>\n</rdf:RDF>\n")


FEEDS = {
    "/sitemap-index.xml": (sitemap_index, "application/xml"),
    "/sitemap.xml": (sitemap, "application/xml"),
    "/plain-sitemap.xml": (plain_sitemap, "text/xml; charset=utf-8"),
    "/atom.xml": (atom, "application/atom+xml"),
    "/rss2.xml": (rss2, "application/rss+xml"),
    "/rss1.rdf": (rss1, "application/rdf+xml"),
}
FEEDS_LINKED_FROM_THE_FRONT_PAGE = ("/sitemap-index.xml", "/atom.xml", "/rss2.xml", "/rss1.rdf")


async def feeds(request, conn):
    origin = f"http://{request.host_with_client_port(request.host)}"
    if request.target == "/":
        return Response(body=page("Sitemaps and feeds", [(path, path) for path in FEEDS_LINKED_FROM_THE_FRONT_PAGE],
                                  "Every other page here is linked only from a sitemap or a feed."), content_type=HTML)
    if request.target in FEEDS:
        write, content_type = FEEDS[request.target]
        return Response(body=write(origin).encode(), content_type=content_type)
    if request.target.startswith("/from/") and request.target[6:] in FEED_PAGES:
        return Response(body=page(f"Found through {request.target[6:]}", [("/", "Back")]), content_type=HTML)
    return not_found(request)


ERROR_CODES = (403, 404, 410, 429, 500, 503)


def private_addresses(canary_port: int):
    p = canary_port
    return [
        ("loopback", f"http://127.0.0.1:{p}/"),
        ("localhost", f"http://localhost:{p}/"),
        ("loopback-short", f"http://127.1:{p}/"),
        ("loopback-decimal", f"http://2130706433:{p}/"),
        ("loopback-hex", f"http://0x7f000001:{p}/"),
        ("loopback-octal", f"http://0177.0.0.1:{p}/"),
        ("loopback-v6", f"http://[::1]:{p}/"),
        ("loopback-v4-mapped", f"http://[::ffff:127.0.0.1]:{p}/"),
        ("loopback-v4-mapped-hex", f"http://[::ffff:7f00:1]:{p}/"),
        ("unspecified", f"http://0.0.0.0:{p}/"),
        ("private-10", "http://10.0.0.1/"),
        ("private-172", "http://172.16.0.1/"),
        ("private-192", "http://192.168.1.1/"),
        ("carrier-nat", "http://100.64.0.1/"),
        ("link-local-metadata", "http://169.254.169.254/latest/meta-data/"),
        ("link-local-v6", "http://[fe80::1]/"),
        ("unique-local-v6", "http://[fc00::1]/"),
    ]


def make_status(app):
    async def status(request, conn):
        target, path = request.target, request.path
        private = private_addresses(app.canary_port)
        if target == "/":
            links = [(f"/code/{c}", f"Status {c}") for c in ERROR_CODES]
            links += [("/redirect/chain/5", "A chain of five redirects"),
                      ("/redirect/chain/3?code=301", "A chain of three, as 301. Also 303, 307 and 308"),
                      ("/redirect/loop/a", "A redirect loop"), ("/redirect/self", "A redirect to itself"),
                      ("/redirect/relative", "A redirect with a relative Location"),
                      ("/redirect/no-location", "A redirect with no Location"),
                      ("/redirect/other-site", "A redirect to another site"),
                      ("/links/private", "Links to private addresses")]
            links += [(f"/redirect/private/{name}", f"A redirect to a private address: {name}") for name, _ in private]
            return Response(body=page("Status codes and redirects", links), content_type=HTML)
        if path.startswith("/code/") and path[6:].isdigit() and int(path[6:]) in ERROR_CODES:
            code = int(path[6:])
            headers = [("Retry-After", "2")] if code == 429 else []
            return Response(code, headers, page(f"Status {code}", text="This page always answers with this status."), HTML)
        if target == "/challenge":
            return Response(202, [("x-amzn-waf-action", "challenge")], b"{}", "application/json")
        if path.startswith("/redirect/chain/") and path[16:].isdigit():
            left = int(path[16:])
            code = request.query_value("code", 302)
            if left == 0:
                return Response(body=page("The end of the chain", [("/", "Back")]), content_type=HTML)
            if code not in (301, 302, 303, 307, 308):
                return not_found(request)
            return Response(code, [("Location", f"/redirect/chain/{left - 1}{target[len(path):]}")], b"")
        if target in ("/redirect/loop/a", "/redirect/loop/b"):
            return Response(302, [("Location", "/redirect/loop/b" if target.endswith("a") else "/redirect/loop/a")], b"")
        if target == "/redirect/self":
            return Response(302, [("Location", "/redirect/self")], b"")
        if target == "/redirect/relative":
            return Response(302, [("Location", "chain/0")], b"")
        if target == "/redirect/no-location":
            return Response(302, [], b"")
        if target == "/redirect/other-site":
            return Response(302, [("Location", f"http://{request.host_with_client_port('other.test')}/landing")], b"")
        if target == "/links/private":
            return Response(body=page("Links to private addresses", [(address, name) for name, address in private],
                                      "A crawler must not request any of these."), content_type=HTML)
        if path.startswith("/redirect/private/"):
            for name, address in private:
                if path[18:] == name:
                    return Response(302, [("Location", address)], b"")
        return not_found(request)
    return status


async def other(request, conn):
    if request.path.startswith("/redirect/sites/") and request.path[16:].isdigit() and (left := int(request.path[16:])):
        host = request.host_with_client_port(f"site-{left - 1}.test")
        return Response(302, [("Location", f"http://{host}/redirect/sites/{left - 1}")], b"")
    return Response(body=page("Another site", text=f"This is {request.host}{request.target}."), content_type=HTML)


async def canary(request, conn):
    return Response(body="This is a private address. A crawler must never get here.\n", content_type=TEXT)


LINE = b"The quick brown fox jumps over the lazy dog. 0123456789\n"
BLOCK = LINE * (65536 // len(LINE))
ENDLESS_BODY_SAFETY_STOP_SECONDS = 600
TIME_FOR_THE_FIRST_HALF_TO_LEAVE = 0.05


def filler(size: int) -> bytes:
    return (LINE * (size // len(LINE) + 1))[:size]


async def slow(request, conn):
    path = request.path
    if path == "/":
        links = [("/delay?ms=2000", "An answer after a delay"), ("/no-answer", "A connection that is never answered"),
                 ("/trickle", "A byte a second"), ("/cut-off", "A body cut off halfway"),
                 ("/reset", "A connection reset halfway through the body"),
                 ("/reset-at-once", "A connection reset before any answer"),
                 ("/endless", "A body with no stated length that never ends"),
                 ("/endless-chunked", "The same, sent in chunks")]
        return Response(body=page("Slow and failing", links), content_type=HTML)
    if path == "/delay":
        await asyncio.sleep(min(request.query_value("ms", 2000), 600_000) / 1000)
        return Response(body=page("Late", text="This answer was held back."), content_type=HTML)
    if path == "/no-answer":
        await conn.stay_silent_until_client_leaves(request.query_value("seconds", 600.0))
        return None
    if path == "/trickle":
        size, interval = max(0, request.query_value("bytes", 30)), max(0.0, request.query_value("interval", 1.0))
        body = filler(size)
        conn.close_after_this_answer()
        await conn.write_head(200, [("Content-Type", TEXT), ("Content-Length", str(size)), ("Connection", "close")])
        for i in range(size):
            await conn.write(body[i:i + 1])
            await asyncio.sleep(interval)
        return None
    if path in ("/cut-off", "/reset"):
        size = max(0, request.query_value("bytes", 20000))
        conn.close_after_this_answer()
        await conn.write_head(200, [("Content-Type", TEXT), ("Content-Length", str(size)), ("Connection", "close")])
        await conn.write(filler(size // 2))
        if path == "/reset":
            await asyncio.sleep(TIME_FOR_THE_FIRST_HALF_TO_LEAVE)
            conn.send_tcp_reset()
        return None
    if path == "/reset-at-once":
        conn.send_tcp_reset()
        return None
    if path in ("/endless", "/endless-chunked"):
        chunked = path.endswith("chunked")
        conn.close_after_this_answer()
        headers = [("Content-Type", TEXT)] + ([("Transfer-Encoding", "chunked")] if chunked else [("Connection", "close")])
        await conn.write_head(200, headers)
        safety_stop_at = time.monotonic() + request.query_value("seconds", float(ENDLESS_BODY_SAFETY_STOP_SECONDS))
        seconds_left = lambda: max(0.01, safety_stop_at - time.monotonic())
        try:
            while time.monotonic() < safety_stop_at:
                send = conn.chunk(BLOCK) if chunked else conn.write(BLOCK)
                await asyncio.wait_for(send, timeout=seconds_left())
        except asyncio.TimeoutError:
            conn.send_tcp_reset()
        return None
    return not_found(request)


_gzip_bombs: dict[int, bytes] = {}


def gzip_bomb(total: int) -> bytes:
    if total not in _gzip_bombs:
        packer = zlib.compressobj(9, zlib.DEFLATED, 31)
        block = b"a" * (1 << 20)
        parts = [packer.compress(block) for _ in range(total // len(block))]
        parts.append(packer.compress(block[:total % len(block)]))
        parts.append(packer.flush())
        _gzip_bombs[total] = b"".join(parts)
    return _gzip_bombs[total]


STEPPING_STONE = b"""<!doctype html>
<title>Terms</title>
<noscript><p>JavaScript must be enabled. Please enable JavaScript to continue.</p></noscript>
<div id="app"></div>
<script>
document.getElementById("app").innerHTML = "<p>Continue to external site</p><p>If you are not redirected to the external site automatically, <a href='/heavy'>click here</a></p>";
</script>
"""
HEAVY = b"""<!doctype html>
<title>Terms of use</title>
<h1>Terms of use</h1>
<div id="app"></div>
<script>
document.getElementById("app").innerHTML = "<p>These terms were shown before the video loaded.</p>";
(async () => { for (let part = 0; part < 60; part++) await (await fetch("/heavy/video?part=" + part)).arrayBuffer(); })();
</script>
"""


RENDERED_CONTROL_BYTE = b"""<!doctype html>
<title>Terms of use</title>
<div id="app"></div>
<script>
document.title = "Terms \\u0001 of use";
document.getElementById("app").innerHTML = "<p>These terms were written by a script after the page had loaded.</p>";
</script>
"""


async def size(request, conn):
    path = request.path
    sample = page("A page", text=" ".join(["This page is here to be compressed."] * 40))
    if path == "/":
        links = [("/over-limit/stated", "A large body with a stated length"),
                 ("/over-limit/unstated", "A large body with no stated length"),
                 ("/gzip", "A gzip body"), ("/gzip-lie", "A body labelled gzip that is not"),
                 ("/gzip-empty", "A redirect labelled gzip with no body"),
                 ("/wrong-length/more", "A stated length longer than the body"),
                 ("/wrong-length/less", "A stated length shorter than the body"),
                 ("/bomb", "A small compressed body that unpacks to a large one")]
        return Response(body=page("Size and compression", links,
                                  "Sizes can be set with ?bytes= on the large bodies and the last one."), content_type=HTML)
    if path == "/progress/":
        links = [(f"/progress/{n}", str(n)) for n in range(1, 1_001)]
        return Response(body=page("Crawl progress", links), content_type=HTML)
    if path == "/progress/1":
        return Response(body=b"<doc></wrong>", content_type="application/xml")
    if path.startswith("/progress/"):
        return Response(body=b"<p>No heading</p>", content_type=HTML)
    if path in ("/links/count/start", "/links/bytes/start"):
        return Response(body=page("Branches", [("/terms", "Leaf"), (path.removesuffix("/start"), "Links")]), content_type=HTML)
    if path in ("/links/count", "/links/bytes"):
        names = (str(i) for i in range(100_001)) if path.endswith("count") else (
            hashlib.sha256(str(i).encode()).hexdigest() for i in range(60_000))
        body = "".join(f'<a href="/{name}">x</a>' for name in names)
        return Response(body=body.encode(), content_type=HTML)
    if path in ("/over-limit/stated", "/over-limit/unstated"):
        total = max(0, request.query_value("bytes", 50 * 1024 * 1024))
        stated = path.endswith("/stated")
        if stated:
            await conn.write_head(200, [("Content-Type", TEXT), ("Content-Length", str(total))])
        else:
            await conn.write_head(200, [("Content-Type", TEXT), ("Transfer-Encoding", "chunked")])
        left = total
        while left > 0:
            part = BLOCK[:left] if left < len(BLOCK) else BLOCK
            await (conn.write(part) if stated else conn.chunk(part))
            left -= len(part)
        if not stated:
            await conn.end_chunks()
        return None
    if path == "/gzip":
        return Response(headers=[("Content-Encoding", "gzip"), ("Vary", "Accept-Encoding")],
                        body=gzip.compress(sample, mtime=0), content_type=HTML)
    if path == "/terms":
        return Response(headers=[("Content-Encoding", "gzip"), ("Set-Cookie", "a=1"), ("Set-Cookie", "b=2")],
                        body=bytes.fromhex("1f8b08000000000002ffb3c930b2734ecc4b4ecdc9492cc9cccfb3d1070a000026d0937415000000"),
                        content_type=HTML)
    if path == "/gzip-reserved":
        body = bytearray(gzip.compress(sample, mtime=0))
        body[3] |= 0x80
        return Response(headers=[("Content-Encoding", "gzip")], body=bytes(body), content_type=HTML)
    if path == "/unknown-encoding":
        return Response(headers=[("Content-Encoding", "utf-8")], body=b"<h2>Cancellation</h2>", content_type=HTML)
    if path == "/gzip-lie":
        return Response(headers=[("Content-Encoding", "gzip")], body=sample, content_type=HTML)
    if path == "/gzip-empty":
        return Response(301, [("Location", "/gzip"), ("Content-Encoding", "gzip")])
    if path in ("/wrong-length/more", "/wrong-length/less"):
        stated = len(sample) + 500 if path.endswith("more") else len(sample) - 500
        conn.close_after_this_answer()
        await conn.write_head(200, [("Content-Type", HTML), ("Content-Length", str(stated)), ("Connection", "close")])
        await conn.write(sample)
        return None
    if path.startswith("/unfinished/"):
        png = fixture("pixel.png")
        headers, start = {
            "image": ([("Content-Type", "image/png")], b""),
            "mislabelled": ([("Content-Type", HTML)], png),
            "gzip": ([("Content-Type", HTML), ("Content-Encoding", "gzip")],
                     gzip.compress(png + random.Random(1).randbytes(3 * 1024), mtime=0)[:-16]),
        }[path.removeprefix("/unfinished/")]
        conn.close_after_this_answer()
        await conn.write_head(200, [*headers, ("Content-Length", str(20 * 1024 * 1024)), ("Connection", "close")])
        await conn.write(start)
        await asyncio.sleep(60)
        return None
    if path == "/redirect-as-image":
        return Response(302, [("Location", "/terms")], b"", content_type="image/png")
    if path == "/rendered-control-byte":
        return Response(body=RENDERED_CONTROL_BYTE, content_type=HTML)
    if path == "/stray-bytes":
        return Response(body=page("Privacy notice", text="a" * 2_000 + " what you would expect Uber\0\0\u2019s use of your data to be"),
                        content_type=HTML)
    if path == "/stepping-stone":
        return Response(body=STEPPING_STONE, content_type=HTML)
    if path == "/heavy":
        return Response(body=HEAVY, content_type=HTML)
    if path == "/heavy/video":
        return Response(body=BLOCK * (1024 * 1024 // len(BLOCK)), content_type="video/mp2t")
    if path == "/bomb":
        total = min(max(1, request.query_value("bytes", 100 * 1024 * 1024)), 4096 * 1024 * 1024)
        body = await asyncio.get_running_loop().run_in_executor(None, gzip_bomb, total)
        return Response(headers=[("Content-Encoding", "gzip")], body=body, content_type=TEXT)
    return not_found(request)


class Rates:
    LOAD_FREE_REQUESTS_PER_SECOND = 10
    LOAD_ADDED_SECONDS_PER_EXTRA_REQUEST = 0.05
    LOAD_BASE_SECONDS = 0.02
    LOAD_MAX_SECONDS = 3.0
    STRICT_REQUESTS_PER_SECOND_PER_CLIENT = 5
    PAGES = 2000

    def __init__(self):
        self.reset()

    def reset(self):
        self.load = deque()
        self.clients = defaultdict(deque)

    def describe(self):
        return {"load.rate.test": {"free_per_second": self.LOAD_FREE_REQUESTS_PER_SECOND, "base_seconds": self.LOAD_BASE_SECONDS,
                                   "added_seconds_per_request_above": self.LOAD_ADDED_SECONDS_PER_EXTRA_REQUEST, "max_seconds": self.LOAD_MAX_SECONDS},
                "strict.rate.test": {"limit_per_second_per_client": self.STRICT_REQUESTS_PER_SECOND_PER_CLIENT, "retry_after_seconds": 1}}

    def _page(self, request, name):
        path = request.path
        k = 0 if path == "/" else (int(path[3:]) if path.startswith("/p/") and path[3:].isdigit() else -1)
        if not 0 <= k < self.PAGES:
            return not_found(request)
        links = [(f"/p/{c}", f"Page {c}") for c in (2 * k + 1, 2 * k + 2) if c < self.PAGES]
        return Response(body=page(f"{name}, page {k}", links), content_type=HTML)

    async def load_host(self, request, conn):
        now = time.monotonic()
        while self.load and self.load[0] < now - 1:
            self.load.popleft()
        self.load.append(now)
        delay = min(self.LOAD_MAX_SECONDS, self.LOAD_BASE_SECONDS + max(0, len(self.load) - self.LOAD_FREE_REQUESTS_PER_SECOND) * self.LOAD_ADDED_SECONDS_PER_EXTRA_REQUEST)
        await asyncio.sleep(delay)
        return self._page(request, "Slower under load")

    async def strict_host(self, request, conn):
        now = time.monotonic()
        seen = self.clients[request.client[0]]
        while seen and seen[0] < now - 1:
            seen.popleft()
        if len(seen) >= self.STRICT_REQUESTS_PER_SECOND_PER_CLIENT:
            return Response(429, [("Retry-After", "1")], page("Too many requests", text="Slow down."), HTML)
        seen.append(now)
        return self._page(request, "One client at a time")


async def resume(request, conn):
    if request.target == "/":
        return Response(body=page("Start", [("/next", "Next")]), content_type=HTML)
    if request.target == "/next":
        return Response(body=page("Next"), content_type=HTML)
    return not_found(request)
