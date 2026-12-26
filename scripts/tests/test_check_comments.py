import unittest

from scripts.check_comments import comments


class Comments(unittest.TestCase):
    def test_finds_comments_but_not_the_same_text_in_strings(self):
        for name, text, found in [
            ("a.sql", "SELECT '/*', '--'", []),
            ("a.sql", "SELECT 1 -- why", [1]),
            ("a.css", 'a { content: "/*" }', []),
            ("a.css", "a {\n  /* why */\n}", [2]),
            ("a.toml", 'colour = "#fff"\nsize = "1" # why', [2]),
            ("a.yml", "- run: echo ${name#v}\n- run: test # why", [2]),
            ("a.sh", "#!/bin/sh\necho \"$#\" # why", [2]),
            ("a.rs", 'let a = "// text"; // why', [1]),
            ("a.py", 'a = "# text"  # why', [1]),
        ]:
            with self.subTest(name=name, text=text):
                self.assertEqual(comments(name, text), found)
