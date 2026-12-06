"""Helpers for the test server's own tests: one server shared by all of them,
and a client that reads raw bytes, so broken responses can be checked as sent."""
from __future__ import annotations

import asyncio
import atexit
import json
import os
import shutil
import socket
import tempfile
import threading
import time

from testserver.app import App

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
BATCH = os.path.join(ROOT, "testdata", "batch-001.tar.gz")


class Running:
    """A server on free ports, in a thread of its own."""

    def __init__(self):
        self.dir = tempfile.mkdtemp(prefix="owc-test-server-")
        self.log_path = os.path.join(self.dir, "requests.jsonl")
        self.loop = asyncio.new_event_loop()
        self.app = App(port=0, control_port=0, canary_port=0, log_path=self.log_path, batches=[BATCH])
        self.thread = threading.Thread(target=self.loop.run_forever, daemon=True)
        self.thread.start()
        asyncio.run_coroutine_threadsafe(self.app.start(), self.loop).result(120)
        self.port, self.control, self.canary = self.app.port, self.app.control_port, self.app.canary_port

    def stop(self):
        asyncio.run_coroutine_threadsafe(self.app.stop(), self.loop).result(10)
        self.loop.call_soon_threadsafe(self.loop.stop)
        self.thread.join(5)
        shutil.rmtree(self.dir, ignore_errors=True)


_server = None


def server() -> Running:
    global _server
    if _server is None:
        _server = Running()
        atexit.register(_server.stop)
    return _server


class Reply:
    def __init__(self, raw: bytes, ended: str, seconds: float):
        self.raw = raw
        self.ended = ended            # "closed", "timeout", "reset" or "enough"
        self.seconds = seconds
        head, mark, self.body = raw.partition(b"\r\n\r\n")
        self.has_head = bool(mark)
        self.status = None
        self.headers = []
        if self.has_head:
            lines = head.decode("latin-1").split("\r\n")
            self.status = int(lines[0].split(" ")[1])
            for line in lines[1:]:
                name, _, value = line.partition(":")
                self.headers.append((name, value.strip()))

    def header(self, name: str):
        for key, value in self.headers:
            if key.lower() == name.lower():
                return value
        return None

    def unchunked(self) -> bytes:
        out, rest = b"", self.body
        while rest:
            size, _, rest = rest.partition(b"\r\n")
            n = int(size, 16)
            if n == 0:
                break
            out, rest = out + rest[:n], rest[n + 2:]
        return out


def fetch(host: str, target: str = "/", method: str = "GET", port: int | None = None, timeout: float = 10.0,
          enough: int | None = None, address: str = "127.0.0.1", headers=()) -> Reply:
    """One request on a fresh connection. Reads until the server closes, the
    time runs out, the connection is reset, or `enough` bytes have arrived."""
    port = port or server().port
    family = socket.AF_INET6 if ":" in address else socket.AF_INET
    started = time.monotonic()
    raw, ended = b"", "closed"
    with socket.socket(family, socket.SOCK_STREAM) as s:
        s.settimeout(timeout)
        s.connect((address, port))
        lines = [f"{method} {target} HTTP/1.1", f"Host: {host}", "Connection: close", "User-Agent: owc-test"]
        lines += [f"{name}: {value}" for name, value in headers]
        s.sendall(("\r\n".join(lines) + "\r\n\r\n").encode("latin-1"))
        while True:
            try:
                data = s.recv(65536)
            except socket.timeout:
                ended = "timeout"
                break
            except ConnectionResetError:
                ended = "reset"
                break
            if not data:
                break
            raw += data
            if enough is not None and len(raw) >= enough:
                ended = "enough"
                break
    return Reply(raw, ended, time.monotonic() - started)


def control(target: str, method: str = "GET") -> Reply:
    return fetch("control", target, method=method, port=server().control, timeout=120)


def control_json(target: str):
    reply = control(target)
    return json.loads(reply.body.decode("utf-8"))


def log_lines(wait_for=None, seconds: float = 5.0):
    """The request log, read from the control port. With `wait_for`, a function
    of the lines, keep reading until it is true or the time is up."""
    deadline = time.monotonic() + seconds
    while True:
        lines = [json.loads(line) for line in control("/log").body.decode("utf-8").splitlines() if line]
        if wait_for is None or wait_for(lines) or time.monotonic() > deadline:
            return lines
        time.sleep(0.05)
