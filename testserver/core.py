"""The connection loop.

Requests are read by hand and responses are written byte by byte, with no web
framework in between. That is on purpose: a framework repairs wrong lengths,
cut-off bodies and bad compression, and those are exactly what this server has
to be able to send.
"""
from __future__ import annotations

import asyncio
import datetime
import http
import json
import os
import socket
import struct
import sys
import time
import traceback

IDLE_SECONDS = 60          # how long a connection may sit between requests
MAX_REQUEST_BODY = 1 << 20  # request bodies are read and thrown away, up to this


class ClientGone(Exception):
    """The client closed the connection while we were still sending."""


class HeadSent(Exception):
    """The request was a HEAD and its headers are out: there is nothing more to send."""


def phrase(status: int) -> str:
    try:
        return http.HTTPStatus(status).phrase
    except ValueError:
        return "Status"


def encode_header(text: str) -> bytes:
    try:
        return text.encode("latin-1")
    except UnicodeEncodeError:
        return text.encode("utf-8")


class Request:
    def __init__(self, method, target, version, headers, client, listener):
        self.method = method
        self.target = target          # as sent, such as /item?id=5
        self.version = version
        self.headers = headers        # list of [name, value], in the order sent
        self.client = client          # (address, port)
        self.listener = listener      # "main", "canary" or "control"
        if target.startswith(("http://", "https://")):   # absolute form
            rest = target.split("://", 1)[1]
            authority, slash, tail = rest.partition("/")
            target = "/" + tail
            self.target = target
            host_raw = authority
        else:
            host_raw = self.header("host") or ""
        self.host_raw = host_raw
        self.host, self.port = split_authority(host_raw)
        self.path, _, self.query_string = target.partition("?")
        self.query = {}
        for pair in self.query_string.split("&"):
            if pair:
                key, _, value = pair.partition("=")
                self.query[key] = value

    def header(self, name: str):
        name = name.lower()
        for key, value in self.headers:
            if key.lower() == name:
                return value
        return None

    def q(self, name: str, default):
        """A query value, converted to the type of the default."""
        if name not in self.query:
            return default
        try:
            return type(default)(self.query[name])
        except ValueError:
            return default

    def authority(self, host: str) -> str:
        """`host` with the same port the client used, so links stay reachable."""
        return f"{host}:{self.port}" if self.port else host


def split_authority(text: str):
    text = text.strip().lower()
    if text.startswith("["):                      # [::1]:8082
        end = text.find("]")
        host, rest = text[: end + 1], text[end + 1:]
        return host, rest[1:] if rest.startswith(":") else ""
    host, _, port = text.partition(":")
    return host, port


class Response:
    def __init__(self, status=200, headers=None, body=b"", content_type=None, close=False):
        self.status = status
        self.headers = list(headers or [])
        if content_type:
            self.headers.insert(0, ("Content-Type", content_type))
        self.body = body.encode("utf-8") if isinstance(body, str) else body
        self.close = close


class Conn:
    """One connection. A handler either returns a Response, or writes by hand."""

    def __init__(self, reader, writer):
        self.reader = reader
        self.writer = writer
        self.aborted = False
        self.begin(None)

    def begin(self, request):
        self.status = None
        self.body_bytes = 0
        self.client_gone = False
        self.keep_alive = True
        self.head_only = bool(request and request.method == "HEAD")
        if request is not None:
            wants = (request.header("connection") or "").lower()
            if wants == "close" or (request.version == "HTTP/1.0" and wants != "keep-alive"):
                self.keep_alive = False

    async def write(self, data: bytes, body: bool = True):
        if self.client_gone:
            raise ClientGone()
        try:
            self.writer.write(data)
            await self.writer.drain()
        except (ConnectionError, OSError):
            self.client_gone = True
            raise ClientGone()
        if body:
            self.body_bytes += len(data)
        await asyncio.sleep(0)                     # let other connections have a turn during a long body

    async def head(self, status: int, headers, reason: str | None = None):
        """Write the status line and the headers exactly as given."""
        self.status = status
        out = [f"HTTP/1.1 {status} {reason or phrase(status)}".encode("latin-1")]
        out += [encode_header(name) + b": " + encode_header(value) for name, value in headers]
        await self.write(b"\r\n".join(out) + b"\r\n\r\n", body=False)
        if self.head_only:                         # whatever the handler meant to send next, a HEAD gets no body
            raise HeadSent()

    async def send(self, response: Response):
        """Write a well-formed response."""
        headers = list(response.headers)
        names = {name.lower() for name, _ in headers}
        bodiless = response.status in (204, 304) or response.status < 200
        if "content-length" not in names and not bodiless:
            headers.append(("Content-Length", str(len(response.body))))
        if response.close:
            self.keep_alive = False
        if not self.keep_alive:
            headers.append(("Connection", "close"))
        await self.head(response.status, headers)
        if response.body and not bodiless:
            await self.write(response.body)

    async def chunk(self, data: bytes):
        await self.write(b"%x\r\n" % len(data), body=False)
        await self.write(data)
        await self.write(b"\r\n", body=False)

    async def end_chunks(self):
        await self.write(b"0\r\n\r\n", body=False)

    def will_close(self):
        """Called by handlers that leave the connection unusable for a next request."""
        self.keep_alive = False

    def reset(self):
        """Close with a TCP reset instead of a normal close."""
        self.keep_alive = False
        self.aborted = True
        sock = self.writer.get_extra_info("socket")
        if sock is not None:
            try:
                sock.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
            except OSError:
                pass
        self.writer.transport.abort()

    async def until_client_leaves(self, seconds: float):
        """Wait, sending nothing, until the client closes or the time is up."""
        self.keep_alive = False
        try:
            await asyncio.wait_for(self.reader.read(1), seconds)
            self.client_gone = True
        except asyncio.TimeoutError:
            pass
        except (ConnectionError, OSError):
            self.client_gone = True


def parse_head(raw: bytes, client, listener):
    try:
        lines = raw.decode("latin-1").split("\r\n")
        method, target, version = lines[0].split(" ")
        headers = []
        for line in lines[1:]:
            if line:
                name, _, value = line.partition(":")
                headers.append([name.strip(), value.strip()])
        if not target or not version.startswith("HTTP/"):
            return None
        return Request(method.upper(), target, version, headers, client, listener)
    except ValueError:
        return None


class RequestLog:
    """One JSON line per request, in a file that is wiped when the server starts."""

    def __init__(self, path: str):
        self.path = path
        os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
        self.file = open(path, "w", encoding="utf-8")
        self.count = 0

    def write(self, entry: dict):
        self.count += 1
        entry = {"n": self.count, **entry}
        self.file.write(json.dumps(entry, ensure_ascii=False) + "\n")
        self.file.flush()

    def reset(self):
        self.file.seek(0)
        self.file.truncate()
        self.count = 0

    def read(self) -> bytes:
        with open(self.path, "rb") as f:
            return f.read()

    def close(self):
        self.file.close()


def now_utc() -> str:
    return datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.%fZ")


async def serve_connection(app, listener: str, reader, writer):
    """Serve requests on one connection until either side is done with it."""
    peer = writer.get_extra_info("peername") or ("?", 0)
    conn = Conn(reader, writer)
    app.connections.add(writer)
    app.tasks.add(asyncio.current_task())
    try:
        while True:
            try:
                raw = await asyncio.wait_for(reader.readuntil(b"\r\n\r\n"), IDLE_SECONDS)
            except (asyncio.IncompleteReadError, asyncio.LimitOverrunError,
                    asyncio.TimeoutError, ConnectionError, OSError):
                break
            received = now_utc()
            started = time.monotonic()
            request = parse_head(raw[:-4], peer, listener)
            if request is None:
                conn.begin(None)                   # forget the request before: it may have been a HEAD
                try:
                    await conn.send(Response(400, body="Bad request\n", content_type="text/plain", close=True))
                except (ClientGone, HeadSent):
                    pass
                break
            length = request.header("content-length")
            unread = bool(request.header("transfer-encoding"))
            if length and length.isdigit() and int(length) > 0:
                if int(length) <= MAX_REQUEST_BODY:
                    try:
                        await asyncio.wait_for(reader.readexactly(int(length)), IDLE_SECONDS)
                    except (asyncio.IncompleteReadError, asyncio.TimeoutError, ConnectionError, OSError):
                        break
                else:
                    unread = True
            conn.begin(request)
            if unread:                             # a body we did not read: answer, then close
                conn.keep_alive = False
            scenario = "?"
            try:
                scenario, handler, methods = app.route(listener, request)
                if request.method not in methods:
                    result = Response(405, [("Allow", ", ".join(methods))], "Method not allowed\n", "text/plain")
                else:
                    result = await handler(request, conn)
                if isinstance(result, Response):
                    await conn.send(result)
            except (ClientGone, HeadSent):
                pass
            except Exception:                      # a bug in a scenario must not take the server down
                traceback.print_exc(file=sys.stderr)
                conn.keep_alive = False
                if conn.status is None:
                    try:
                        await conn.send(Response(500, body="The test server failed\n", content_type="text/plain"))
                    except (ClientGone, HeadSent):
                        pass
            if listener != "control":
                app.log.write({
                    "time": received,
                    "listener": listener,
                    "client": f"{peer[0]}:{peer[1]}",
                    "host": request.host_raw,
                    "method": request.method,
                    "target": request.target,
                    "headers": request.headers,
                    "scenario": scenario,
                    "status": conn.status,
                    "bytes_sent": conn.body_bytes,
                    "duration_ms": round((time.monotonic() - started) * 1000, 3),
                    "client_closed_early": conn.client_gone,
                })
            if not conn.keep_alive or conn.client_gone or conn.aborted:
                break
    finally:
        app.connections.discard(writer)
        app.tasks.discard(asyncio.current_task())
        if not conn.aborted:
            try:
                writer.close()
                await writer.wait_closed()
            except (ConnectionError, OSError):
                pass
