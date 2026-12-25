from __future__ import annotations

import asyncio
from email.utils import formatdate
import functools
import glob
import json
import os
from urllib.parse import unquote

from . import gen, scenarios
from .core import RequestLog, Response, serve_connection
from .replay import SUFFIX as REPLAY_SUFFIX, Replay
from .scenarios import HTML, TEXT, not_found, page

READ = ("GET", "HEAD")
LOOPBACK_V4 = "127.0.0.1"
LOOPBACK_V6 = "::1"
DEFAULT_LOG = os.path.join("target", "test-server", "requests.jsonl")


def default_batches():
    return sorted(glob.glob(os.path.join("testdata", "batch-*.tar.gz")))


async def start_server_if_the_machine_has_ipv6(handler, address: str, port: int):
    try:
        return await asyncio.start_server(handler, address, port)
    except OSError:
        return None


class App:
    def __init__(self, port=8080, control_port=8081, canary_port=8082, bind="127.0.0.1",
                 log_path=DEFAULT_LOG, seed=1, batches=None):
        self.port, self.control_port, self.canary_port = port, control_port, canary_port
        self.bind = bind
        self.log_path = log_path
        self.seed = seed
        self.batches = default_batches() if batches is None else list(batches)
        self.servers = []
        self.connections = set()
        self.tasks = set()
        self.log = None

        self.big = gen.Site("big", "big.test", [
            ("", [("about", "plain"), ("news", "html")]),
            ("docs", [("guide", "dir"), ("reference", "plain"), ("api", "plain")]),
            ("shop", [("item", "query"), ("category", "plain")]),
            ("blog", [("posts", "html"), ("tags", "plain")]),
        ], pages_per_host=25_000, seed=seed)
        self.small = gen.Site("small", "small.co.uk", [
            ("", [("about", "plain"), ("news", "html")]),
            ("news", [("story", "dir"), ("item", "query")]),
        ], pages_per_host=60, seed=seed, orphans=5)
        self.sites = [self.big, self.small]
        self.rates = scenarios.Rates()
        self.replay = Replay(self.batches)

    async def start(self):
        self.log = RequestLog(self.log_path)
        listen = lambda name: functools.partial(serve_connection, self, name)
        main = await asyncio.start_server(listen("main"), self.bind, self.port)
        control = await asyncio.start_server(listen("control"), self.bind, self.control_port)
        self.port = main.sockets[0].getsockname()[1]
        self.control_port = control.sockets[0].getsockname()[1]
        self.servers = [main, control] + await self._start_canary_on_loopback_only(listen("canary"))
        self.hosts = self._hosts()

    async def _start_canary_on_loopback_only(self, handler):
        v4 = await asyncio.start_server(handler, LOOPBACK_V4, self.canary_port)
        self.canary_port = v4.sockets[0].getsockname()[1]
        v6 = await start_server_if_the_machine_has_ipv6(handler, LOOPBACK_V6, self.canary_port)
        return [v4] + ([v6] if v6 else [])

    async def stop(self):
        for server in self.servers:
            server.close()
        await self._drop_connected_clients_without_waiting()
        try:
            await asyncio.wait_for(asyncio.gather(*(s.wait_closed() for s in self.servers)), 2)
        except asyncio.TimeoutError:
            pass
        if self.log:
            self.log.close()

    async def _drop_connected_clients_without_waiting(self):
        for writer in list(self.connections):
            writer.transport.abort()
        for task in list(self.tasks):
            task.cancel()
        if self.tasks:
            await asyncio.wait(list(self.tasks), timeout=2)

    def _hosts(self):
        hosts = {}
        for site in self.sites:
            for host in site.hosts:
                hosts[host] = (site.name, self._site(site))
        hosts["trap.test"] = ("trap", self._trap)
        hosts["resume.test"] = ("resume", scenarios.resume)
        hosts["formats.test"] = ("formats", scenarios.formats)
        hosts["feeds.test"] = ("feeds", scenarios.feeds)
        hosts["status.test"] = ("status", scenarios.make_status(self))
        hosts["slow.test"] = ("slow", scenarios.slow)
        hosts["size.test"] = ("size", scenarios.size)
        hosts["load.rate.test"] = ("rate-load", self.rates.load_host)
        hosts["strict.rate.test"] = ("rate-strict", self.rates.strict_host)
        hosts["other.test"] = ("other", scenarios.other)
        for i in range(20):
            hosts[f"site-{i}.test"] = ("other", scenarios.other)
        hosts[REPLAY_SUFFIX[1:]] = ("replay", self.replay.handle)
        return hosts

    def route(self, listener, request):
        if listener == "control":
            return "control", self._control, ("GET", "HEAD", "POST")
        if listener == "canary":
            return "private-reached", scenarios.canary, READ
        host = request.host
        if host in self.hosts:
            name, handler = self.hosts[host]
            return name, handler, READ
        if host.endswith(REPLAY_SUFFIX):
            return "replay", self.replay.handle, READ
        if host in ("", "localhost") or host.startswith("[") or host.replace(".", "").isdigit():
            return "index", self._index, READ
        return "unknown-host", self._unknown, READ

    def _site(self, site):
        async def handler(request, conn):
            node = site.locate(request.host, request.target)
            if node is None:
                return not_found(request)
            return Response(body=site.render(*node, request.port), content_type=HTML)
        return handler

    async def _trap(self, request, conn):
        body = gen.trap_page(request.target)
        return not_found(request) if body is None else Response(body=body, content_type=HTML)

    async def _index(self, request, conn):
        links = [(f"http://{host}:{self.port}/", f"{host} ({name})") for host, (name, _) in self.hosts.items()]
        return Response(body=page("OWC test server", links,
                                  "Each host name is a scenario. These names do not resolve by themselves: "
                                  f"try  curl --resolve big.test:{self.port}:127.0.0.1 http://big.test:{self.port}/"),
                        content_type=HTML)

    async def _unknown(self, request, conn):
        return Response(404, body=f"No scenario is named {request.host!r}.\nKnown hosts: {', '.join(self.hosts)}\n",
                        content_type=TEXT)

    def describe(self):
        private = scenarios.private_addresses(self.canary_port)
        return {
            "ports": {"main": self.port, "control": self.control_port, "canary": self.canary_port},
            "seed": self.seed,
            "hosts": [{"host": host, "scenario": name} for host, (name, _) in self.hosts.items()],
            "host_suffixes": [{"suffix": REPLAY_SUFFIX, "scenario": "replay"}],
            "generated_sites": [{"site": s.domain, "hosts": s.hosts, "linked_pages_per_host": s.per_host,
                                 "orphan_pages_per_host": s.orphans} for s in self.sites],
            "rates": self.rates.describe(),
            "private_addresses": [{"name": name, "address": address, "reaches_canary": f":{self.canary_port}/" in address}
                                  for name, address in private],
            "batches": [os.path.basename(b) for b in self.batches],
        }

    async def _control(self, request, conn):
        as_json = lambda data, status=200: Response(status, body=json.dumps(data, ensure_ascii=False, indent=1) + "\n",
                                                    content_type="application/json")
        path = request.path
        if path == "/":
            return Response(headers=[("Date", formatdate(usegmt=True))],
                            body="OWC test server, control port.\n"
                                 "GET  /hosts      every host name, the ports, and the settings of each scenario\n"
                                 "GET  /log        the request log, one JSON line per request\n"
                                 "POST /reset      empty the log and forget the rate counters\n"
                                 "GET  /expected   ?pattern=  [&from=] [&port=] [&fingerprints=1]\n"
                                 "                 the addresses a crawl of that pattern must capture\n"
                                 "GET  /replay     every saved response and the address it is replayed at\n",
                            content_type=TEXT)
        if path == "/hosts":
            return as_json(self.describe())
        if path == "/log":
            return Response(body=self.log.read(), content_type="application/x-ndjson")
        if path == "/reset":
            if request.method != "POST":
                return Response(405, [("Allow", "POST")], "Use POST\n", TEXT)
            self.log.reset()
            self.rates.reset()
            return Response(204)
        if path == "/expected":
            pattern = unquote(request.query.get("pattern", ""))
            if not pattern:
                return as_json({"error": "give a pattern, such as ?pattern=*.big.test/*"}, 400)
            work = functools.partial(gen.expected, self.sites, pattern,
                                     start=unquote(request.query.get("from", "")) or None,
                                     port=request.query.get("port", ""),
                                     fingerprints=request.query.get("fingerprints") == "1")
            result = await asyncio.get_running_loop().run_in_executor(None, work)
            return as_json(result, 400 if "error" in result else 200)
        if path == "/replay":
            return as_json(self.replay.describe(request.query.get("port", "")))
        return Response(404, body="No such control address\n", content_type=TEXT)
