"""Hosts generated from a seed.

Every page is a pure function of the seed and its address, so nothing is stored
and every run is identical. Because the generator knows every link it will ever
serve, it can also run a crawl of its own in memory and say which addresses a
pattern must capture. That list is the right answer a crawler is checked against.
"""
from __future__ import annotations

import hashlib
import posixpath
import re
from collections import deque

MASK = (1 << 64) - 1

WORDS = (
    "river stone market lantern harbour winter copper garden signal thread window letter "
    "mountain paper engine orchard station bridge meadow candle ladder island compass velvet "
    "harvest marble pocket silver timber valley anchor basket cotton drift ember fable glacier "
    "hollow ivory juniper kettle lumen mosaic nectar oyster pebble quarry ripple saddle tundra "
    "umber violet willow yonder zephyr atlas beacon cinder dapple echo"
).split()


def mix(*parts) -> int:
    data = "/".join(str(p) for p in parts).encode()
    return int.from_bytes(hashlib.blake2b(data, digest_size=8).digest(), "big")


class Rng:
    """splitmix64. Small, and the same on every version of Python."""

    def __init__(self, seed: int):
        self.state = seed & MASK

    def next(self) -> int:
        self.state = (self.state + 0x9E3779B97F4A7C15) & MASK
        z = self.state
        z = ((z ^ (z >> 30)) * 0xBF58476D1CE4E5B9) & MASK
        z = ((z ^ (z >> 27)) * 0x94D049BB133111EB) & MASK
        return z ^ (z >> 31)

    def below(self, n: int) -> int:
        return self.next() % n

    def pick(self, items):
        return items[self.below(len(items))]

    def words(self, low: int, high: int) -> str:
        return " ".join(self.pick(WORDS) for _ in range(low + self.below(high - low + 1)))


def escape(text: str) -> str:
    return text.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;").replace('"', "&quot;")


def relative(from_target: str, to_target: str) -> str:
    """The link from one address to another on the same host, written relative to the page."""
    from_path = from_target.split("?")[0]
    to_path, mark, query = to_target.partition("?")
    base = from_path[: from_path.rfind("/") + 1]
    rel = posixpath.relpath(to_path, base)
    if to_path.endswith("/") and not rel.endswith("/"):
        rel += "/"
    if rel.split("/")[0].find(":") >= 0:      # a first segment with a colon would read as a scheme
        rel = "./" + rel
    return rel + mark + query


class Site:
    """One generated site: a registered domain and the hosts under it."""

    # how an address is written, by kind of section
    SHAPES = {
        "plain": (lambda sec, j: f"/{sec}/{j}", re.compile(r"^/([a-z]+)/(\d+)$")),
        "dir": (lambda sec, j: f"/{sec}/{j}/", re.compile(r"^/([a-z]+)/(\d+)/$")),
        "html": (lambda sec, j: f"/{sec}/{2000 + j % 25}/{j}.html", re.compile(r"^/([a-z]+)/\d{4}/(\d+)\.html$")),
        "query": (lambda sec, j: f"/{sec}?id={j}", re.compile(r"^/([a-z]+)\?id=(\d+)$")),
    }

    def __init__(self, name, domain, hosts, pages_per_host, seed, orphans=25):
        self.name = name
        self.domain = domain
        self.hosts = [(f"{sub}.{domain}" if sub else domain) for sub, _ in hosts]
        self.sections = [sections for _, sections in hosts]
        self.per_host = pages_per_host
        self.orphans = orphans
        self.seed = seed
        self.index = {host: h for h, host in enumerate(self.hosts)}

    # -- addresses ---------------------------------------------------------

    def target(self, h: int, j: int) -> str:
        if j == 0:
            return "/"
        section, shape = self.sections[h][j % len(self.sections[h])]
        return self.SHAPES[shape][0](section, j)

    def locate(self, host: str, target: str):
        """The page at an address, as (host number, page number), or None."""
        h = self.index.get(host)
        if h is None:
            return None
        if target == "/":
            return (h, 0)
        for _, pattern in self.SHAPES.values():
            m = pattern.match(target)
            if m and str(int(m.group(2))) == m.group(2):
                j = int(m.group(2))
                if 1 <= j < self.per_host + self.orphans and self.target(h, j) == target:
                    return (h, j)
        return None

    def address(self, node, port: str = "") -> str:
        h, j = node
        return f"http://{self.hosts[h]}{':' + port if port else ''}{self.target(h, j)}"

    def key(self, node) -> str:
        """The address as a pattern sees it: host and target, no scheme and no port."""
        h, j = node
        return self.hosts[h] + self.target(h, j)

    # -- links -------------------------------------------------------------

    def links(self, h: int, j: int):
        """Every page this page links to, in page order. Pages numbered from
        `per_host` up are orphans: they exist, and nothing links to them."""
        m = self.per_host
        out = [(h, 0)]
        if j >= m:
            return out
        for child in (2 * j + 1, 2 * j + 2):       # a tree, so every page can be reached from the front page
            if child < m:
                out.append((h, child))
        rng = Rng(mix(self.seed, self.name, "links", h, j))
        # two pages of the same section. A round for one section finds most of
        # it through these, and not all of it: some pages have no link from
        # inside their own section.
        width = len(self.sections[h])
        r = j % width
        count = (m - 1) // width if r == 0 else (m - 1 - r) // width + 1
        for _ in range(2):
            out.append((h, (r or width) + width * rng.below(count)))
        out.append((h, rng.below(m)))
        out.append((rng.below(len(self.hosts)), rng.below(m)))
        if j == 0:                                 # the front page links to the first page of each section
            out += [(h, first) for first in range(1, width + 1) if first < m]
            out += [(k, 0) for k in range(len(self.hosts)) if k != h] if h == 0 else [(0, 0)]
        return out

    # -- pages -------------------------------------------------------------

    def render(self, h: int, j: int, port: str = "") -> bytes:
        rng = Rng(mix(self.seed, self.name, "page", h, j))
        suffix = f":{port}" if port else ""
        here = self.target(h, j)
        title = rng.words(2, 4).title()
        items = []
        for n, (h2, j2) in enumerate(self.links(h, j)):
            to = self.target(h2, j2)
            form = rng.below(4)
            if h2 != h:
                href = (f"//{self.hosts[h2]}{suffix}{to}" if form == 3 else f"http://{self.hosts[h2]}{suffix}{to}")
            elif form == 0:
                href = f"http://{self.hosts[h]}{suffix}{to}"
            elif form == 1:
                href = to
            elif form == 2:
                href = relative(here, to)
            else:
                href = f"//{self.hosts[h]}{suffix}{to}"
            items.append(f'<li><a href="{escape(href)}">{escape(rng.words(1, 4))}</a></li>')
            if n == 1:                             # the same page again, with a fragment
                items.append(f'<li><a href="{escape(href)}#part-2">{escape(rng.words(1, 3))}</a></li>')
        decoys = ['<a href="#top">Back to top</a>']
        pick = rng.below(8)
        if pick < 3:                               # a link to another site
            decoys.append(f'<a href="http://other.test{suffix}/from/{self.name}/{h}/{j}">{escape(rng.words(1, 3))}</a>')
        if pick == 3:
            decoys.append(f'<a href="mailto:hello@{self.domain}">Write to us</a>')
        if pick == 4:
            decoys.append('<a href="javascript:void(0)">Open menu</a>')
        if pick == 5:
            decoys.append('<a href="tel:+15555550100">Call us</a>')
        paragraphs = "\n".join(f"<p>{escape(rng.words(20, 60))}.</p>" for _ in range(2 + rng.below(4)))
        html = (
            "<!doctype html>\n"
            f'<html lang="en">\n<head>\n<meta charset="utf-8">\n<title>{escape(title)} - {self.hosts[h]}</title>\n</head>\n'
            f'<body id="top">\n<h1>{escape(title)}</h1>\n{paragraphs}\n'
            f"<ul>\n" + "\n".join(items) + "\n</ul>\n"
            f"<p>{' | '.join(decoys)}</p>\n</body>\n</html>\n"
        )
        return html.encode("utf-8")


class Pattern:
    """An address pattern as the design writes them: `*` matches anything,
    slashes included, and a leading `*.` also matches the bare domain."""

    def __init__(self, text: str):
        text = text.strip()
        for scheme in ("http://", "https://"):
            if text.startswith(scheme):
                text = text[len(scheme):]
        if "/" not in text:
            text += "/"
        host, slash, rest = text.partition("/")
        text = host.lower().split(":")[0] + slash + rest     # host names have no case, and a pattern has no port
        self.text = text
        convert = lambda s: "".join(".*" if c == "*" else re.escape(c) for c in s)
        if text.startswith("*."):
            rest = text[2:]
            # any host under the name, and the name itself. Not a slash: the wildcard stays inside the host name
            self.regex = re.compile(r"(?:[^/]*\.)?" + convert(rest) + r"\Z", re.S)
            self.start = rest.split("/")[0] + "/"            # the front page of the name that follows
        else:
            self.regex = re.compile(convert(text) + r"\Z", re.S)
            self.start = text.split("*")[0]                  # the fixed part, before the first *
        self.single = "*" not in text

    def matches(self, key: str) -> bool:
        return bool(self.regex.match(key))


def split_key(text: str):
    text = text.strip()
    for scheme in ("http://", "https://"):
        if text.startswith(scheme):
            text = text[len(scheme):]
    host, slash, rest = text.partition("/")
    return host.lower().split(":")[0], "/" + rest


def expected(sites, pattern_text: str, start: str | None = None, port: str = "", fingerprints: bool = False):
    """Which addresses a round for this pattern must capture.

    This follows the rules in docs/architecture/crawling.md: where a round
    starts, that a starting page outside the pattern is read for links but not
    kept, and that only links matching the pattern are followed.
    """
    pattern = Pattern(pattern_text)
    host, target = split_key(start or pattern.start)
    site = next((s for s in sites if host in s.index), None)
    if site is None:
        return {"error": f"no generated site has the host {host!r}", "pattern": pattern.text}
    result = {"pattern": pattern.text, "site": site.domain, "start": f"http://{host}{':' + port if port else ''}{target}",
              "start_exists": True, "front_page_fallback": False, "also_fetched": []}
    node = site.locate(host, target)
    if node is None:
        result["start_exists"] = False
        if pattern.single:                         # one address, fetched once, whatever comes back
            return {**result, "count": 0, "addresses": []}
        result["front_page_fallback"] = True       # the host's front page is read once, for matching links
        node = (site.index[host], 0)
    seen = {node}
    queue = deque([node])
    kept = []
    while queue:
        current = queue.popleft()
        if pattern.matches(site.key(current)):
            kept.append(current)
        else:
            result["also_fetched"].append(site.address(current, port))
        for link in site.links(*current):
            if link not in seen and pattern.matches(site.key(link)):
                seen.add(link)
                queue.append(link)
    kept.sort()
    result["count"] = len(kept)
    result["addresses"] = [site.address(n, port) for n in kept]
    if fingerprints:
        result["sha256"] = [hashlib.sha256(site.render(h, j, port)).hexdigest() for h, j in kept]
    return result


# -- the link trap -------------------------------------------------------------

def days_in(year: int, month: int) -> int:
    if month == 2:
        return 29 if (year % 4 == 0 and (year % 100 != 0 or year % 400 == 0)) else 28
    return 30 if month in (4, 6, 9, 11) else 31


TRAP_MONTH = re.compile(r"^/calendar/(\d+)/(\d{1,2})/$")
TRAP_DAY = re.compile(r"^/calendar/(\d+)/(\d{1,2})/(\d{1,2})$")


def trap_page(target: str):
    """A calendar that goes on for ever. Returns the page, or None for an unknown address."""
    def shell(title, links):
        items = "\n".join(f'<li><a href="{href}">{text}</a></li>' for href, text in links)
        return (f'<!doctype html>\n<html lang="en">\n<head>\n<meta charset="utf-8">\n<title>{title}</title>\n</head>\n'
                f"<body>\n<h1>{title}</h1>\n<ul>\n{items}\n</ul>\n</body>\n</html>\n").encode()

    if target == "/":
        return shell("Events", [("/calendar/2026/12/", "Calendar")])
    m = TRAP_MONTH.match(target)
    if m:
        year, month = int(m.group(1)), int(m.group(2))
        if year < 1 or not 1 <= month <= 12 or m.groups() != (str(year), str(month)):
            return None
        nxt = (year + 1, 1) if month == 12 else (year, month + 1)
        links = [(f"/calendar/{nxt[0]}/{nxt[1]}/", "Next month")]
        if (year, month) != (1, 1):
            prev = (year - 1, 12) if month == 1 else (year, month - 1)
            links.append((f"/calendar/{prev[0]}/{prev[1]}/", "Previous month"))
        links += [(f"/calendar/{year}/{month}/{d}", f"Day {d}") for d in range(1, days_in(year, month) + 1)]
        return shell(f"Events in {year}-{month:02d}", links)
    m = TRAP_DAY.match(target)
    if m:
        year, month, day = int(m.group(1)), int(m.group(2)), int(m.group(3))
        if (year < 1 or not 1 <= month <= 12 or not 1 <= day <= days_in(year, month)
                or m.groups() != (str(year), str(month), str(day))):
            return None
        return shell(f"Events on {year}-{month:02d}-{day:02d}",
                     [(f"/calendar/{year}/{month}/", "Back to the month"), ("/", "Events")])
    return None
