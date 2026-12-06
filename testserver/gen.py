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


class SplitMix64:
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


def relative_link(from_target: str, to_target: str) -> str:
    from_path = from_target.split("?")[0]
    to_path, mark, query = to_target.partition("?")
    base = from_path[: from_path.rfind("/") + 1]
    rel = posixpath.relpath(to_path, base)
    if to_path.endswith("/") and not rel.endswith("/"):
        rel += "/"
    first_segment_would_read_as_a_scheme = ":" in rel.split("/")[0]
    if first_segment_would_read_as_a_scheme:
        rel = "./" + rel
    return rel + mark + query


class Site:
    ADDRESS_SHAPES = {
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

    def target(self, h: int, j: int) -> str:
        if j == 0:
            return "/"
        section, shape = self.sections[h][j % len(self.sections[h])]
        return self.ADDRESS_SHAPES[shape][0](section, j)

    def locate(self, host: str, target: str):
        h = self.index.get(host)
        if h is None:
            return None
        if target == "/":
            return (h, 0)
        for _, pattern in self.ADDRESS_SHAPES.values():
            m = pattern.match(target)
            if m and str(int(m.group(2))) == m.group(2):
                j = int(m.group(2))
                if 1 <= j < self.per_host + self.orphans and self.target(h, j) == target:
                    return (h, j)
        return None

    def address(self, node, port: str = "") -> str:
        h, j = node
        return f"http://{self.hosts[h]}{':' + port if port else ''}{self.target(h, j)}"

    def host_and_target(self, node) -> str:
        h, j = node
        return self.hosts[h] + self.target(h, j)

    def is_orphan(self, j: int) -> bool:
        return j >= self.per_host

    def tree_children(self, j: int):
        return [child for child in (2 * j + 1, 2 * j + 2) if child < self.per_host]

    def random_pages_in_the_same_section(self, h: int, j: int, rng: SplitMix64, how_many: int):
        width = len(self.sections[h])
        r = j % width
        pages_in_section = (self.per_host - 1) // width if r == 0 else (self.per_host - 1 - r) // width + 1
        return [(r or width) + width * rng.below(pages_in_section) for _ in range(how_many)]

    def front_page_links(self, h: int):
        width = len(self.sections[h])
        first_page_of_each_section = [(h, first) for first in range(1, width + 1) if first < self.per_host]
        other_front_pages = [(k, 0) for k in range(len(self.hosts)) if k != h] if h == 0 else [(0, 0)]
        return first_page_of_each_section + other_front_pages

    def links(self, h: int, j: int):
        out = [(h, 0)]
        if self.is_orphan(j):
            return out
        out += [(h, child) for child in self.tree_children(j)]
        rng = SplitMix64(mix(self.seed, self.name, "links", h, j))
        out += [(h, page) for page in self.random_pages_in_the_same_section(h, j, rng, 2)]
        out.append((h, rng.below(self.per_host)))
        out.append((rng.below(len(self.hosts)), rng.below(self.per_host)))
        if j == 0:
            out += self.front_page_links(h)
        return out

    def render(self, h: int, j: int, port: str = "") -> bytes:
        rng = SplitMix64(mix(self.seed, self.name, "page", h, j))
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
                href = relative_link(here, to)
            else:
                href = f"//{self.hosts[h]}{suffix}{to}"
            items.append(f'<li><a href="{escape(href)}">{escape(rng.words(1, 4))}</a></li>')
            repeated_with_a_fragment = n == 1
            if repeated_with_a_fragment:
                items.append(f'<li><a href="{escape(href)}#part-2">{escape(rng.words(1, 3))}</a></li>')
        links_a_crawl_must_not_follow = ['<a href="#top">Back to top</a>']
        pick = rng.below(8)
        if pick < 3:
            links_a_crawl_must_not_follow.append(f'<a href="http://other.test{suffix}/from/{self.name}/{h}/{j}">{escape(rng.words(1, 3))}</a>')
        if pick == 3:
            links_a_crawl_must_not_follow.append(f'<a href="mailto:hello@{self.domain}">Write to us</a>')
        if pick == 4:
            links_a_crawl_must_not_follow.append('<a href="javascript:void(0)">Open menu</a>')
        if pick == 5:
            links_a_crawl_must_not_follow.append('<a href="tel:+15555550100">Call us</a>')
        paragraphs = "\n".join(f"<p>{escape(rng.words(20, 60))}.</p>" for _ in range(2 + rng.below(4)))
        html = (
            "<!doctype html>\n"
            f'<html lang="en">\n<head>\n<meta charset="utf-8">\n<title>{escape(title)} - {self.hosts[h]}</title>\n</head>\n'
            f'<body id="top">\n<h1>{escape(title)}</h1>\n{paragraphs}\n'
            f"<ul>\n" + "\n".join(items) + "\n</ul>\n"
            f"<p>{' | '.join(links_a_crawl_must_not_follow)}</p>\n</body>\n</html>\n"
        )
        return html.encode("utf-8")


ANY_SUBDOMAIN_OR_NONE = r"(?:[^/]*\.)?"


def host_without_case_or_port(host: str) -> str:
    return host.lower().split(":")[0]


def wildcard_regex(text: str) -> str:
    return "".join(".*" if c == "*" else re.escape(c) for c in text)


class Pattern:
    def __init__(self, text: str):
        text = text.strip()
        for scheme in ("http://", "https://"):
            if text.startswith(scheme):
                text = text[len(scheme):]
        if "/" not in text:
            text += "/"
        host, slash, rest = text.partition("/")
        text = host_without_case_or_port(host) + slash + rest
        self.text = text
        if text.startswith("*."):
            name = text[2:]
            self.regex = re.compile(ANY_SUBDOMAIN_OR_NONE + wildcard_regex(name) + r"\Z", re.S)
            front_page_of_the_name = name.split("/")[0] + "/"
            self.start = front_page_of_the_name
        else:
            self.regex = re.compile(wildcard_regex(text) + r"\Z", re.S)
            fixed_part_before_the_first_wildcard = text.split("*")[0]
            self.start = fixed_part_before_the_first_wildcard
        self.is_one_address = "*" not in text

    def matches(self, host_and_target: str) -> bool:
        return bool(self.regex.match(host_and_target))


def split_host_and_target(text: str):
    text = text.strip()
    for scheme in ("http://", "https://"):
        if text.startswith(scheme):
            text = text[len(scheme):]
    host, slash, rest = text.partition("/")
    return host_without_case_or_port(host), "/" + rest


def expected(sites, pattern_text: str, start: str | None = None, port: str = "", fingerprints: bool = False):
    pattern = Pattern(pattern_text)
    host, target = split_host_and_target(start or pattern.start)
    site = next((s for s in sites if host in s.index), None)
    if site is None:
        return {"error": f"no generated site has the host {host!r}", "pattern": pattern.text}
    result = {"pattern": pattern.text, "site": site.domain, "start": f"http://{host}{':' + port if port else ''}{target}",
              "start_exists": True, "front_page_fallback": False, "also_fetched": []}
    node = site.locate(host, target)
    if node is None:
        result["start_exists"] = False
        if pattern.is_one_address:
            return {**result, "count": 0, "addresses": []}
        result["front_page_fallback"] = True
        node = (site.index[host], 0)
    seen = {node}
    queue = deque([node])
    kept = []
    while queue:
        current = queue.popleft()
        if pattern.matches(site.host_and_target(current)):
            kept.append(current)
        else:
            result["also_fetched"].append(site.address(current, port))
        for link in site.links(*current):
            if link not in seen and pattern.matches(site.host_and_target(link)):
                seen.add(link)
                queue.append(link)
    kept.sort()
    result["count"] = len(kept)
    result["addresses"] = [site.address(n, port) for n in kept]
    if fingerprints:
        result["sha256"] = [hashlib.sha256(site.render(h, j, port)).hexdigest() for h, j in kept]
    return result


def days_in(year: int, month: int) -> int:
    if month == 2:
        return 29 if (year % 4 == 0 and (year % 100 != 0 or year % 400 == 0)) else 28
    return 30 if month in (4, 6, 9, 11) else 31


TRAP_MONTH = re.compile(r"^/calendar/(\d+)/(\d{1,2})/$")
TRAP_DAY = re.compile(r"^/calendar/(\d+)/(\d{1,2})/(\d{1,2})$")


def trap_page(target: str):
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
