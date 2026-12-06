"""Replay of real responses saved under testdata/.

A replay sends the saved status, the saved headers in their saved order, and the
saved bytes. It changes only what has to agree with the replay itself:

- `Content-Length` is the length of the stored body.
- `Content-Encoding` is left out when the body is stored decoded.
- `Transfer-Encoding`, `Connection`, `Keep-Alive` and `Alt-Svc` are left out,
  because they describe the original connection and not this one.
- `Location` is pointed back into this server.

Each saved address gets a host name of its own under `replay.test`, with its
path unchanged, so a link written relative to its page leads to another saved page. A link
written in full still names the real site, because the saved bytes are not
changed:

    https://en.wikipedia.org/wiki/Earth  ->  http://en.wikipedia.org.replay.test/wiki/Earth
    http://www.gov.uk/                   ->  http://www.gov.uk.http.replay.test/
"""
from __future__ import annotations

import json
import os
import tarfile
from urllib.parse import unquote, urljoin, urlsplit

from .core import Response
from .gen import escape
from .scenarios import HTML, not_found

SUFFIX = ".replay.test"
LEFT_OUT = {"content-length", "transfer-encoding", "connection", "keep-alive", "alt-svc"}


def mapped_host(scheme: str, host: str) -> str:
    return host.lower() + (".http" if scheme == "http" else "") + SUFFIX


def split_address(address: str):
    parts = urlsplit(address)
    target = parts.path or "/"
    if parts.query or address.split("#")[0].endswith("?"):
        target += "?" + parts.query
    return parts.scheme.lower(), (parts.hostname or "").lower(), target


class Saved:
    def __init__(self, batch: str, row: dict, body: bytes):
        self.batch = batch
        self.row = row
        self.id = row["id"]
        self.body = body
        scheme, host, target = split_address(row["requested_url"])
        self.host = mapped_host(scheme, host)
        self.target = target

    def location(self, value: str, port: str) -> str:
        """Where a saved redirect leads, inside this server."""
        absolute = urljoin(self.row["requested_url"], value)
        parts = urlsplit(absolute)
        if parts.scheme not in ("http", "https") or not parts.hostname:
            return value
        target = parts.path or "/"
        if parts.query:
            target += "?" + parts.query
        if parts.fragment:
            target += "#" + parts.fragment
        return f"http://{mapped_host(parts.scheme, parts.hostname)}{':' + port if port else ''}{target}"

    def headers(self, port: str = ""):
        """The headers a replay sends: the saved ones, with the changes listed above."""
        out = []
        for name, value in self.row["response_headers"]:
            low = name.lower()
            if low in LEFT_OUT or (low == "content-encoding" and self.row.get("body_decoded")):
                continue
            if low == "location":
                value = self.location(value, port)
            out.append((name, value))
        if self.row["status"] >= 200 and self.row["status"] not in (204, 304):
            out.append(("Content-Length", str(len(self.body))))
        return out


class Replay:
    def __init__(self, archives):
        self.saved: list[Saved] = []
        self.by_address: dict[tuple, Saved] = {}
        self.by_loose: dict[tuple, Saved] = {}
        self.by_id: dict[tuple, Saved] = {}
        for archive in archives:
            self.load(archive)

    def load(self, archive: str):
        name = os.path.basename(archive).split(".")[0]
        # one pass, in the archive's own order: a gzip stream cannot seek back,
        # so reading members out of order decompresses the archive again each time
        with tarfile.open(archive, "r|gz") as tar:
            files = {m.name: tar.extractfile(m).read() for m in tar if m.isfile()}
        manifest = files[f"{name}/manifest.jsonl"].decode("utf-8")
        for line in manifest.splitlines():
            if not line.strip():
                continue
            row = json.loads(line)
            body = b""
            if row.get("body_file"):
                body = files[f"{name}/{row['body_file']}"]
            saved = Saved(name, row, body)
            self.saved.append(saved)
            self.by_id[(name, saved.id)] = saved
            # an address saved in two batches is served from the newest one
            self.by_address[(saved.host, saved.target)] = saved
            self.by_loose[(saved.host, unquote(saved.target))] = saved

    def find(self, request):
        if request.host == SUFFIX[1:]:
            parts = request.path.split("/")
            if len(parts) == 4 and parts[1] == "r":
                return self.by_id.get((parts[2], parts[3]))
            return None
        return (self.by_address.get((request.host, request.target))
                or self.by_loose.get((request.host, unquote(request.target))))

    def describe(self, port: str = ""):
        suffix = f":{port}" if port else ""
        return [{"batch": s.batch, "id": s.id, "address": f"http://{s.host}{suffix}{s.target}",
                 "by_id": f"http://{SUFFIX[1:]}{suffix}/r/{s.batch}/{s.id}",
                 "original": s.row["requested_url"], "status": s.row["status"],
                 "sha256": s.row.get("sha256"), "byte_length": len(s.body),
                 "declared_media_type": s.row.get("declared_media_type"),
                 "actual_format": s.row.get("actual_format"), "tags": s.row.get("tags") or []}
                for s in self.saved]

    async def handle(self, request, conn):
        if request.host == SUFFIX[1:] and request.target == "/":
            rows = "\n".join(
                f'<tr><td>{s.batch}/{s.id}</td><td>{s.row["status"]}</td><td>{escape(str(s.row.get("actual_format") or ""))}</td>'
                f'<td>{escape(", ".join(s.row.get("tags") or []))}</td>'
                f'<td><a href="http://{request.authority(s.host)}{escape(s.target)}">{escape(s.row["requested_url"])}</a></td></tr>'
                for s in self.saved)
            body = (f'<!doctype html>\n<html lang="en">\n<head>\n<meta charset="utf-8">\n<title>Saved responses</title>\n</head>\n'
                    f"<body>\n<h1>Saved responses</h1>\n<p>{len(self.saved)} real responses, replayed as they were served.</p>\n"
                    f"<table>\n<tr><th>Id</th><th>Status</th><th>Format</th><th>Tags</th><th>Address</th></tr>\n{rows}\n</table>\n"
                    "</body>\n</html>\n")
            return Response(body=body, content_type=HTML)
        saved = self.find(request)
        if saved is None:
            return not_found(request)
        status = saved.row["status"]
        await conn.head(status, saved.headers(request.port))
        if saved.body and status >= 200 and status not in (204, 304):
            await conn.write(saved.body)
        return None
