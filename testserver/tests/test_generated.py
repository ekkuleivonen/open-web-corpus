"""The generated hosts: the same on every run, and the generator's own list of
what a pattern must capture agrees with a real crawl of what the server serves."""
from __future__ import annotations

import fnmatch
import hashlib
import re
import unittest
from collections import deque
from urllib.parse import quote, urldefrag, urljoin, urlsplit

from testserver import gen
from testserver.tests.util import control_json, fetch, server

HREF = re.compile(r'<a href="([^"]*)"')


def unescape(text):
    return text.replace("&quot;", '"').replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")


def links_on(address: str, body: bytes):
    """Every http link on a page, resolved, without its fragment."""
    out = []
    for href in HREF.findall(body.decode("utf-8")):
        resolved = urldefrag(urljoin(address, unescape(href)))[0]
        if resolved.startswith("http://"):
            out.append(resolved)
    return out


def in_pattern(pattern: str, key: str) -> bool:
    """The pattern rule, written a second time with the standard library's
    wildcard matching, so that the generator's own rule is checked against
    something it does not share. `key` is an address without scheme or port."""
    wanted_host, _, wanted_path = pattern.partition("/")
    host, _, path = key.partition("/")
    if not fnmatch.fnmatchcase(path, wanted_path.replace("[", "[[]").replace("?", "[?]")):
        return False
    if wanted_host.startswith("*."):                 # any host under the name, or the name itself
        return host == wanted_host[2:] or host.endswith(wanted_host[1:])
    return host == wanted_host


def crawl(pattern: str, start: str):
    """A small crawler that follows the design's rules, over real requests.
    The caller says where the round starts, in the test's own words."""
    port = server().port

    def get(address):
        parts = urlsplit(address)
        target = parts.path + ("?" + parts.query if parts.query else "")
        return fetch(parts.netloc, target)

    def key(address):
        parts = urlsplit(address)
        return parts.hostname + parts.path + ("?" + parts.query if parts.query else "")

    host, _, rest = start.partition("/")
    first = f"http://{host}:{port}/{rest}"
    reply = get(first)
    if reply.status != 200:                          # gives nothing: read the host's front page once
        first = f"http://{host}:{port}/"
        reply = get(first)
    seen, queue, kept, asked = {first}, deque([(first, reply)]), set(), [first]
    while queue:
        address, reply = queue.popleft()
        if in_pattern(pattern, key(address)):
            kept.add(address)
        for link in links_on(address, reply.body):
            if link not in seen and in_pattern(pattern, key(link)):
                seen.add(link)
                asked.append(link)
                queue.append((link, get(link)))
    return kept, asked


class Generated(unittest.TestCase):
    def setUp(self):
        self.big = server().app.big
        self.small = server().app.small

    def test_the_same_seed_gives_the_same_pages(self):
        again = gen.Site("big", "big.test", [("", [("about", "plain"), ("news", "html")]),
                                             ("docs", [("guide", "dir"), ("reference", "plain"), ("api", "plain")]),
                                             ("shop", [("item", "query"), ("category", "plain")]),
                                             ("blog", [("posts", "html"), ("tags", "plain")])],
                         pages_per_host=25_000, seed=self.big.seed)
        other_seed = gen.Site("big", "big.test", [("", [("about", "plain")])], pages_per_host=25_000, seed=self.big.seed + 1)
        for node in [(0, 0), (1, 7), (2, 24_999), (3, 12_345), (0, 25_010)]:
            self.assertEqual(self.big.render(*node), again.render(*node))
            self.assertEqual(self.big.links(*node), again.links(*node))
        self.assertNotEqual(self.big.render(0, 4), other_seed.render(0, 4))
        # and the bytes are pinned, so a change to the generator is noticed
        self.assertEqual(hashlib.sha256(self.big.render(1, 7)).hexdigest(), PINNED)

    def test_the_server_serves_what_the_generator_makes(self):
        for node in [(0, 0), (1, 3), (2, 10), (3, 4), (2, 25_003)]:
            address = self.big.address(node)
            parts = urlsplit(address)
            reply = fetch(parts.netloc, parts.path + ("?" + parts.query if parts.query else ""))
            self.assertEqual((reply.status, reply.body), (200, self.big.render(*node)), address)

    def test_every_address_leads_back_to_its_page(self):
        for site in (self.big, self.small):
            for h in range(len(site.hosts)):
                for j in list(range(0, 40)) + [site.per_host - 1, site.per_host, site.per_host + site.orphans - 1]:
                    self.assertEqual(site.locate(site.hosts[h], site.target(h, j)), (h, j))
                self.assertIsNone(site.locate(site.hosts[h], site.target(h, site.per_host + site.orphans)))
        for wrong in ("/about/1", "/news/2001/2.html", "/about/02", "/nothing", "/about/2/", "/?x=1"):
            self.assertIsNone(self.big.locate("big.test", wrong), wrong)

    def test_links_as_written_lead_where_the_generator_says(self):
        """Absolute, root-relative, path-relative and scheme-relative links all
        have to resolve to the addresses in the generator's own list."""
        for site in (self.big, self.small):
            for h in range(len(site.hosts)):
                for j in list(range(0, 60)) + [site.per_host - 1]:
                    for port in ("", "8080"):
                        page = site.address((h, j), port)
                        found = set(links_on(page, site.render(h, j, port)))
                        there = {site.address(n, port) for n in site.links(h, j)} | {page}
                        outside = {a for a in found if urlsplit(a).hostname == "other.test"}
                        self.assertEqual(found - outside, there, page)
                        self.assertLessEqual(len(outside), 1)

    def test_the_whole_big_site_is_a_hundred_thousand_pages(self):
        result = control_json("/expected?pattern=" + quote("*.big.test/*", safe=""))
        self.assertEqual(result["count"], 100_000)
        self.assertEqual(result["start"], "http://big.test/")
        self.assertEqual((result["start_exists"], result["front_page_fallback"], result["also_fetched"]), (True, False, []))
        hosts = {urlsplit(a).hostname for a in result["addresses"]}
        self.assertEqual(hosts, {"big.test", "docs.big.test", "shop.big.test", "blog.big.test"})
        self.assertEqual(len(set(result["addresses"])), 100_000)
        orphan = self.big.address((1, self.big.per_host + 1))
        self.assertNotIn(orphan, result["addresses"])               # it exists, and nothing links to it
        self.assertEqual(result, control_json("/expected?pattern=" + quote("*.big.test/*", safe="")))

    def test_a_narrow_pattern_on_the_big_site(self):
        result = control_json("/expected?pattern=" + quote("docs.big.test/guide/*", safe=""))
        self.assertEqual(result["start"], "http://docs.big.test/guide/")
        self.assertEqual((result["start_exists"], result["front_page_fallback"]), (False, True))
        self.assertEqual(result["also_fetched"], ["http://docs.big.test/"])
        section = (25_000 - 1) // 3                                  # every guide page that is linked from somewhere
        self.assertGreater(result["count"], section // 2)            # most of the section is found
        self.assertLess(result["count"], section)                    # and not all of it
        self.assertTrue(all(a.startswith("http://docs.big.test/guide/") for a in result["addresses"]))

    def test_a_single_address_and_an_unknown_host(self):
        one = control_json("/expected?pattern=" + quote("shop.big.test/item?id=4", safe=""))
        self.assertEqual(one["addresses"], ["http://shop.big.test/item?id=4"])
        self.assertIn("error", control_json("/expected?pattern=" + quote("nowhere.test/*", safe="")))
        with_from = control_json("/expected?pattern=" + quote("docs.big.test/guide/*", safe="")
                                 + "&from=" + quote("docs.big.test/guide/3/", safe=""))
        self.assertEqual((with_from["start"], with_from["start_exists"]), ("http://docs.big.test/guide/3/", True))

    def test_fingerprints_match_what_is_served(self):
        port = str(server().port)
        result = control_json(f"/expected?pattern={quote('news.small.co.uk/*', safe='')}&port={port}&fingerprints=1")
        self.assertEqual(len(result["sha256"]), result["count"])
        for address, digest in list(zip(result["addresses"], result["sha256"]))[:10]:
            parts = urlsplit(address)
            body = fetch(parts.netloc, parts.path + ("?" + parts.query if parts.query else "")).body
            self.assertEqual(hashlib.sha256(body).hexdigest(), digest, address)

    def test_a_real_crawl_captures_exactly_the_expected_list(self):
        """The crawler here shares no pattern code with the generator. Where a
        round starts is written out by hand for each case, from the rules in
        docs/architecture/crawling.md."""
        port = str(server().port)
        cases = (
            # pattern, --from, where the round starts, is the front page read instead, how many pages
            ("*.small.co.uk/*", None, "small.co.uk/", False, 120),            # the front page of the name after "*."
            ("small.co.uk/*", None, "small.co.uk/", False, 60),               # the fixed part is the front page
            ("news.small.co.uk/story/*", None, "news.small.co.uk/story/", True, None),   # no such page
            ("small.co.uk/news/*", None, "small.co.uk/news/", True, None),
            ("*.small.co.uk/*", "news.small.co.uk/item?id=3", "news.small.co.uk/item?id=3", False, 120),
            ("news.small.co.uk/item*", "news.small.co.uk/", "news.small.co.uk/", False, None),   # a start outside the pattern
        )
        for pattern, named, start, fallback, count in cases:
            query = f"/expected?pattern={quote(pattern, safe='')}&port={port}"
            if named:
                query += "&from=" + quote(named, safe="")
            result = control_json(query)
            self.assertEqual(result["start"], f"http://{start.replace('/', f':{port}/', 1)}", pattern)
            self.assertEqual(result["front_page_fallback"], fallback, pattern)
            kept, asked = crawl(pattern, start)
            self.assertEqual(kept, set(result["addresses"]), pattern)
            self.assertEqual(set(asked) - kept, set(result["also_fetched"]), pattern)
            self.assertGreater(result["count"], 3, pattern)
            if count is not None:
                self.assertEqual(result["count"], count, pattern)
        narrow = control_json(f"/expected?pattern={quote('news.small.co.uk/story/*', safe='')}")
        self.assertLess(narrow["count"], 29)                         # a section is not fully linked from inside itself

    def test_pages_carry_the_links_a_crawl_must_not_follow(self):
        bodies = b"".join(self.small.render(h, j) for h in range(2) for j in range(60)).decode()
        for trap in ('href="http://other.test/', 'href="mailto:', 'href="javascript:', 'href="tel:', '#part-2"', 'href="#top"'):
            self.assertIn(trap, bodies)
        self.assertIn('href="//', bodies)                            # a link without a scheme
        self.assertIn('href="../', bodies)                           # a link relative to the page

    def test_a_page_nothing_links_to_is_still_served(self):
        orphan = self.small.target(1, self.small.per_host + 2)
        self.assertEqual(fetch("news.small.co.uk", orphan).status, 200)


class Patterns(unittest.TestCase):
    """The examples in docs/architecture/crawling.md, checked by hand."""

    def check(self, pattern, yes, no):
        compiled = gen.Pattern(pattern)
        for key in yes:
            self.assertTrue(compiled.matches(key), f"{pattern} should match {key}")
            self.assertTrue(in_pattern(pattern, key), f"the test's own rule: {pattern} should match {key}")
        for key in no:
            self.assertFalse(compiled.matches(key), f"{pattern} should not match {key}")
            self.assertFalse(in_pattern(pattern, key), f"the test's own rule: {pattern} should not match {key}")

    def test_what_each_kind_of_pattern_matches(self):
        self.check("*.example.com/*",
                   yes=["example.com/", "example.com/a/b?c=1", "shop.example.com/", "a.b.example.com/x"],
                   no=["badexample.com/", "example.com.evil.test/", "evil.test/x.example.com/y", "example.org/"])
        self.check("example.com/*", yes=["example.com/", "example.com/a/b"], no=["shop.example.com/", "example.com.au/"])
        self.check("en.wikipedia.org/wiki/*", yes=["en.wikipedia.org/wiki/", "en.wikipedia.org/wiki/A/B"],
                   no=["en.wikipedia.org/w/index.php", "de.wikipedia.org/wiki/A"])
        self.check("en.wikipedia.org/wiki/*/world", yes=["en.wikipedia.org/wiki/a/world", "en.wikipedia.org/wiki/a/b/world"],
                   no=["en.wikipedia.org/wiki/a/world/x", "en.wikipedia.org/wiki/world"])
        self.check("example.com/foo/bar/12", yes=["example.com/foo/bar/12"],
                   no=["example.com/foo/bar/123", "example.com/foo/bar/12/", "example.com/foo/bar/1"])
        self.check("example.com/item?id=4", yes=["example.com/item?id=4"], no=["example.com/itemXid=4", "example.com/item?id=40"])

    def test_where_a_round_starts(self):
        for pattern, start, single in (("*.example.com/*", "example.com/", False), ("example.com/*", "example.com/", False),
                                       ("en.wikipedia.org/wiki/*", "en.wikipedia.org/wiki/", False),
                                       ("en.wikipedia.org/wiki/*/world", "en.wikipedia.org/wiki/", False),
                                       ("example.com/foo/bar/12", "example.com/foo/bar/12", True)):
            compiled = gen.Pattern(pattern)
            self.assertEqual((compiled.start, compiled.single), (start, single), pattern)

    def test_a_pattern_is_read_without_case_in_the_host_and_without_a_port(self):
        plain = control_json("/expected?pattern=" + quote("small.co.uk/*", safe=""))
        self.assertEqual(plain["count"], 60)
        for written in ("SMALL.CO.UK/*", "http://small.co.uk:8080/*", "Small.Co.Uk/*"):
            self.assertEqual(control_json("/expected?pattern=" + quote(written, safe=""))["addresses"], plain["addresses"], written)
        self.assertEqual(gen.Pattern("Example.COM/Path/*").text, "example.com/Path/*")    # the path keeps its case


class Trap(unittest.TestCase):
    def test_the_calendar_never_ends(self):
        self.assertIn(b'href="/calendar/2026/12/"', fetch("trap.test", "/").body)
        target, seen = "/calendar/2026/12/", set()
        for _ in range(30):                                          # thirty months on, still going
            reply = fetch("trap.test", target)
            self.assertEqual(reply.status, 200, target)
            seen.add(target)
            target = re.search(r'href="([^"]+)">Next month', reply.body.decode()).group(1)
        self.assertEqual(len(seen), 30)
        self.assertEqual(target, "/calendar/2029/6/")
        far = fetch("trap.test", "/calendar/123456789/12/").body.decode()
        self.assertIn('href="/calendar/123456790/1/"', far)

    def test_days_and_bad_dates(self):
        february = fetch("trap.test", "/calendar/2028/2/").body.decode()
        self.assertIn('href="/calendar/2028/2/29"', february)       # a leap year
        self.assertNotIn('href="/calendar/2028/2/30"', february)
        self.assertEqual(fetch("trap.test", "/calendar/2028/2/29").status, 200)
        for wrong in ("/calendar/2027/2/29", "/calendar/2026/13/", "/calendar/2026/01/", "/calendar/0/1/", "/calendar/2026/12"):
            self.assertEqual(fetch("trap.test", wrong).status, 404, wrong)


PINNED = "e1c568b9644a25b236704f8983fa8a5ae1b16035b0294e2d69b0ad3503f9fdb1"

if __name__ == "__main__":
    unittest.main()
