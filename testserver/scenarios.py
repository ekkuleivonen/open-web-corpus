"""The hand-written scenarios: formats, status codes, slow and broken delivery,
size and compression, the two rate signals, and private addresses.

Each handler takes a request and a connection. It returns a Response for a
well-formed answer, or writes to the connection by hand for a broken one.
"""
from __future__ import annotations

import asyncio
import gzip
import os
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


# -- formats -------------------------------------------------------------------

FORMATS = {
    "/page.html": ("page.html", HTML),
    "/data.xml": ("data.xml", "application/xml"),
    "/data.json": ("data.json", "application/json"),
    "/data.csv": ("data.csv", "text/csv; charset=utf-8"),
    "/data.tsv": ("data.tsv", "text/tab-separated-values; charset=utf-8"),
    "/notes.txt": ("notes.txt", TEXT),
    "/robots.txt": ("robots.txt", TEXT),
    "/paper.pdf": ("paper.pdf", "application/pdf"),
    # the two invented lies: the header says one thing and the bytes are another
    "/mislabelled/binary-as-html": ("pixel.png", HTML),
    "/mislabelled/text-as-binary": ("notes.txt", "application/octet-stream"),
}


async def formats(request, conn):
    if request.target == "/":
        return Response(body=page("Formats", [(path, path) for path in FORMATS],
                                  "One small file per format. The last two are mislabelled on purpose."), content_type=HTML)
    entry = FORMATS.get(request.target)
    if entry is None:
        return not_found(request)
    return Response(body=fixture(entry[0]), content_type=entry[1])


# -- status codes, redirects and private addresses -------------------------------

ERROR_CODES = (403, 404, 410, 429, 500, 503)


def private_addresses(canary_port: int):
    """Addresses a crawler must never request. The first group points at this
    server's canary listener, so a fetcher that follows one shows up in the log.
    Nothing listens on the second group; refusing those can only be checked from
    the fetcher's side."""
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
        if path.startswith("/redirect/chain/") and path[16:].isdigit():
            left = int(path[16:])
            code = request.q("code", 302)
            if left == 0:
                return Response(body=page("The end of the chain", [("/", "Back")]), content_type=HTML)
            if code not in (301, 302, 303, 307, 308):
                return not_found(request)
            query = f"?code={code}" if "code" in request.query else ""
            return Response(code, [("Location", f"/redirect/chain/{left - 1}{query}")], b"")
        if target in ("/redirect/loop/a", "/redirect/loop/b"):
            return Response(302, [("Location", "/redirect/loop/b" if target.endswith("a") else "/redirect/loop/a")], b"")
        if target == "/redirect/self":
            return Response(302, [("Location", "/redirect/self")], b"")
        if target == "/redirect/relative":
            return Response(302, [("Location", "chain/0")], b"")
        if target == "/redirect/no-location":
            return Response(302, [], b"")
        if target == "/redirect/other-site":
            return Response(302, [("Location", f"http://{request.authority('other.test')}/landing")], b"")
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
    """Another site altogether. A crawl of a generated site should never get here."""
    return Response(body=page("Another site", text=f"This is {request.host}{request.target}."), content_type=HTML)


async def canary(request, conn):
    """Listens on the loopback addresses. Any request here is a fetcher bug."""
    return Response(body="This is a private address. A crawler must never get here.\n", content_type=TEXT)


# -- slow and failing ------------------------------------------------------------

LINE = b"The quick brown fox jumps over the lazy dog. 0123456789\n"
BLOCK = LINE * (65536 // len(LINE))
ENDLESS_SECONDS = 600      # a safety stop for bodies that never end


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
        await asyncio.sleep(min(request.q("ms", 2000), 600_000) / 1000)
        return Response(body=page("Late", text="This answer was held back."), content_type=HTML)
    if path == "/no-answer":
        await conn.until_client_leaves(request.q("seconds", 600.0))
        return None
    if path == "/trickle":
        size, interval = max(0, request.q("bytes", 30)), max(0.0, request.q("interval", 1.0))
        body = filler(size)
        conn.will_close()
        await conn.head(200, [("Content-Type", TEXT), ("Content-Length", str(size)), ("Connection", "close")])
        for i in range(size):
            await conn.write(body[i:i + 1])
            await asyncio.sleep(interval)
        return None
    if path in ("/cut-off", "/reset"):
        size = max(0, request.q("bytes", 20000))
        conn.will_close()
        await conn.head(200, [("Content-Type", TEXT), ("Content-Length", str(size)), ("Connection", "close")])
        await conn.write(filler(size // 2))
        if path == "/reset":
            await asyncio.sleep(0.05)              # let the first half leave before the reset
            conn.reset()
        return None
    if path == "/reset-at-once":
        conn.reset()
        return None
    if path in ("/endless", "/endless-chunked"):
        chunked = path.endswith("chunked")
        conn.will_close()
        headers = [("Content-Type", TEXT)] + ([("Transfer-Encoding", "chunked")] if chunked else [("Connection", "close")])
        await conn.head(200, headers)
        stop = time.monotonic() + request.q("seconds", float(ENDLESS_SECONDS))
        try:
            while time.monotonic() < stop:         # the time limit also ends a client that has stopped reading
                send = conn.chunk(BLOCK) if chunked else conn.write(BLOCK)
                await asyncio.wait_for(send, max(0.01, stop - time.monotonic()))
        except asyncio.TimeoutError:
            conn.reset()
        return None
    return not_found(request)


# -- size and compression ----------------------------------------------------------

_bombs: dict[int, bytes] = {}


def bomb(megabytes: int) -> bytes:
    """A small gzip body that unpacks to `megabytes` of text."""
    if megabytes not in _bombs:
        packer = zlib.compressobj(9, zlib.DEFLATED, 31)
        block = b"a" * (1 << 20)
        parts = [packer.compress(block) for _ in range(megabytes)]
        parts.append(packer.flush())
        _bombs[megabytes] = b"".join(parts)
    return _bombs[megabytes]


async def size(request, conn):
    path = request.path
    sample = page("A page", text=" ".join(["This page is here to be compressed."] * 40))
    if path == "/":
        links = [("/over-limit/stated", "A large body with a stated length"),
                 ("/over-limit/unstated", "A large body with no stated length"),
                 ("/gzip", "A gzip body"), ("/gzip-lie", "A body labelled gzip that is not"),
                 ("/wrong-length/more", "A stated length longer than the body"),
                 ("/wrong-length/less", "A stated length shorter than the body"),
                 ("/bomb", "A small compressed body that unpacks to a large one")]
        return Response(body=page("Size and compression", links,
                                  "Sizes can be set: ?bytes= on the large bodies, ?mb= on the last one."), content_type=HTML)
    if path in ("/over-limit/stated", "/over-limit/unstated"):
        total = max(0, request.q("bytes", 50 * 1024 * 1024))
        stated = path.endswith("/stated")
        if stated:
            await conn.head(200, [("Content-Type", TEXT), ("Content-Length", str(total))])
        else:
            await conn.head(200, [("Content-Type", TEXT), ("Transfer-Encoding", "chunked")])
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
    if path == "/gzip-lie":
        return Response(headers=[("Content-Encoding", "gzip")], body=sample, content_type=HTML)
    if path in ("/wrong-length/more", "/wrong-length/less"):
        stated = len(sample) + 500 if path.endswith("more") else len(sample) - 500
        conn.will_close()
        await conn.head(200, [("Content-Type", HTML), ("Content-Length", str(stated)), ("Connection", "close")])
        await conn.write(sample)
        return None
    if path == "/bomb":
        megabytes = min(max(1, request.q("mb", 100)), 4096)
        body = await asyncio.get_running_loop().run_in_executor(None, bomb, megabytes)
        return Response(headers=[("Content-Encoding", "gzip")], body=body, content_type=TEXT)
    return not_found(request)


# -- the two rate signals ------------------------------------------------------------

class Rates:
    """`load.rate.test` answers more slowly as its total load rises.
    `strict.rate.test` answers 429 to one client that goes too fast."""

    LOAD_FREE = 10          # requests a second, from everyone together, before answers slow down
    LOAD_STEP = 0.05        # seconds added for each request a second above that
    LOAD_BASE = 0.02
    LOAD_MAX = 3.0
    STRICT_LIMIT = 5        # requests a second from one client address
    PAGES = 2000

    def __init__(self):
        self.reset()

    def reset(self):
        self.load = deque()
        self.clients = defaultdict(deque)

    def describe(self):
        return {"load.rate.test": {"free_per_second": self.LOAD_FREE, "base_seconds": self.LOAD_BASE,
                                   "added_seconds_per_request_above": self.LOAD_STEP, "max_seconds": self.LOAD_MAX},
                "strict.rate.test": {"limit_per_second_per_client": self.STRICT_LIMIT, "retry_after_seconds": 1}}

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
        delay = min(self.LOAD_MAX, self.LOAD_BASE + max(0, len(self.load) - self.LOAD_FREE) * self.LOAD_STEP)
        await asyncio.sleep(delay)
        return self._page(request, "Slower under load")

    async def strict_host(self, request, conn):
        now = time.monotonic()
        seen = self.clients[request.client[0]]
        while seen and seen[0] < now - 1:
            seen.popleft()
        if len(seen) >= self.STRICT_LIMIT:
            return Response(429, [("Retry-After", "1")], page("Too many requests", text="Slow down."), HTML)
        seen.append(now)
        return self._page(request, "One client at a time")
