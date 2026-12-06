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

IDLE_SECONDS_BETWEEN_REQUESTS = 60
MAX_REQUEST_BODY_TO_DISCARD = 1 << 20


class ClientGone(Exception):
    pass


class HeadGetsNoBody(Exception):
    pass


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


def split_absolute_form(target: str):
    rest = target.split("://", 1)[1]
    authority, _, tail = rest.partition("/")
    return authority, "/" + tail


class Request:
    def __init__(self, method: str, target_as_sent: str, version: str, headers: list[list[str]],
                 client: tuple[str, int], listener: str):
        self.method = method
        self.version = version
        self.headers = headers
        self.client = client
        self.listener = listener
        if target_as_sent.startswith(("http://", "https://")):
            host_raw, target = split_absolute_form(target_as_sent)
        else:
            host_raw, target = self.header("host") or "", target_as_sent
        self.target = target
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

    def query_value(self, name: str, default):
        if name not in self.query:
            return default
        try:
            return type(default)(self.query[name])
        except ValueError:
            return default

    def host_with_client_port(self, host: str) -> str:
        return f"{host}:{self.port}" if self.port else host


def split_bracketed_ipv6_authority(text: str):
    end = text.find("]")
    host, rest = text[: end + 1], text[end + 1:]
    return host, rest[1:] if rest.startswith(":") else ""


def split_authority(text: str):
    text = text.strip().lower()
    if text.startswith("["):
        return split_bracketed_ipv6_authority(text)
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


async def let_other_connections_run():
    await asyncio.sleep(0)


class Conn:
    def __init__(self, reader, writer):
        self.reader = reader
        self.writer = writer
        self.aborted = False
        self.start_exchange(None)

    def start_exchange(self, request):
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
        await let_other_connections_run()

    async def write_head(self, status: int, headers, reason: str | None = None):
        self.status = status
        out = [f"HTTP/1.1 {status} {reason or phrase(status)}".encode("latin-1")]
        out += [encode_header(name) + b": " + encode_header(value) for name, value in headers]
        await self.write(b"\r\n".join(out) + b"\r\n\r\n", body=False)
        if self.head_only:
            raise HeadGetsNoBody()

    async def send_well_formed(self, response: Response):
        headers = list(response.headers)
        names = {name.lower() for name, _ in headers}
        bodiless = response.status in (204, 304) or response.status < 200
        if "content-length" not in names and not bodiless:
            headers.append(("Content-Length", str(len(response.body))))
        if response.close:
            self.keep_alive = False
        if not self.keep_alive:
            headers.append(("Connection", "close"))
        await self.write_head(response.status, headers)
        if response.body and not bodiless:
            await self.write(response.body)

    async def chunk(self, data: bytes):
        await self.write(b"%x\r\n" % len(data), body=False)
        await self.write(data)
        await self.write(b"\r\n", body=False)

    async def end_chunks(self):
        await self.write(b"0\r\n\r\n", body=False)

    def close_after_this_answer(self):
        self.keep_alive = False

    def send_tcp_reset(self):
        self.keep_alive = False
        self.aborted = True
        sock = self.writer.get_extra_info("socket")
        if sock is not None:
            try:
                sock.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
            except OSError:
                pass
        self.writer.transport.abort()

    async def stay_silent_until_client_leaves(self, seconds: float):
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


async def send_unless_client_gone(conn: Conn, response: Response):
    try:
        await conn.send_well_formed(response)
    except (ClientGone, HeadGetsNoBody):
        pass


async def discard_request_body(reader, request: Request) -> bool:
    length = request.header("content-length")
    if request.header("transfer-encoding"):
        return True
    if not (length and length.isdigit() and int(length) > 0):
        return False
    if int(length) > MAX_REQUEST_BODY_TO_DISCARD:
        return True
    try:
        await asyncio.wait_for(reader.readexactly(int(length)), IDLE_SECONDS_BETWEEN_REQUESTS)
    except (asyncio.IncompleteReadError, asyncio.TimeoutError, ConnectionError, OSError):
        raise ClientGone()
    return False


async def answer_a_scenario_bug_and_keep_serving(conn: Conn):
    traceback.print_exc(file=sys.stderr)
    conn.keep_alive = False
    if conn.status is None:
        await send_unless_client_gone(conn, Response(500, body="The test server failed\n", content_type="text/plain"))


async def serve_connection(app, listener: str, reader, writer):
    peer = writer.get_extra_info("peername") or ("?", 0)
    conn = Conn(reader, writer)
    app.connections.add(writer)
    app.tasks.add(asyncio.current_task())
    try:
        while True:
            try:
                raw = await asyncio.wait_for(reader.readuntil(b"\r\n\r\n"), IDLE_SECONDS_BETWEEN_REQUESTS)
            except (asyncio.IncompleteReadError, asyncio.LimitOverrunError,
                    asyncio.TimeoutError, ConnectionError, OSError):
                break
            received = now_utc()
            started = time.monotonic()
            request = parse_head(raw[:-4], peer, listener)
            if request is None:
                conn.start_exchange(None)
                await send_unless_client_gone(conn, Response(400, body="Bad request\n", content_type="text/plain", close=True))
                break
            try:
                body_left_unread = await discard_request_body(reader, request)
            except ClientGone:
                break
            conn.start_exchange(request)
            if body_left_unread:
                conn.keep_alive = False
            scenario = "?"
            try:
                scenario, handler, methods = app.route(listener, request)
                if request.method not in methods:
                    result = Response(405, [("Allow", ", ".join(methods))], "Method not allowed\n", "text/plain")
                else:
                    result = await handler(request, conn)
                if isinstance(result, Response):
                    await conn.send_well_formed(result)
            except (ClientGone, HeadGetsNoBody):
                pass
            except Exception:
                await answer_a_scenario_bug_and_keep_serving(conn)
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
