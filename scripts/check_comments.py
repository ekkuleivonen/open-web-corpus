import ast
import io
import re
import subprocess
import sys
import tokenize
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
COMMAND_HELP = "crates/owc/src/main.rs"
FIXTURES = ("testserver/fixtures/", "testdata/")
RUST = re.compile(
    r"""b?r(?P<hashes>\#*)".*?"(?P=hashes)|"(?:\\.|[^"\\])*"|'(?:\\[^']+|[^'\\])'|(?P<comment>//[^\n]*|/\*.*?\*/)""",
    re.DOTALL,
)
TEXT = r"""'[^']*'|"[^"]*"|"""
BLOCKS = {
    ".css": TEXT + r"(?P<comment>/\*)",
    ".html": r"(?P<comment><!--(?!\[))",
    ".svg": r"(?P<comment><!--)",
    ".xml": r"(?P<comment><!--)",
    ".sql": TEXT + r"(?P<comment>--|/\*)",
}
HASH = r"""^(?:[^'"#\n]|"[^"\n]*"|'[^'\n]*'|(?<=\S)#)*?(?P<comment>(?<!\S)#(?!!/))"""
HASHES = (".toml", ".yml", ".yaml", ".sh")


def rust(text: str, name: str) -> list[int]:
    return [
        text.count("\n", 0, found.start()) + 1
        for found in RUST.finditer(text)
        if found["comment"] and not (name == COMMAND_HELP and found["comment"].startswith("///"))
    ]


def python(text: str) -> list[int]:
    lines = [
        token.start[0]
        for token in tokenize.generate_tokens(io.StringIO(text).readline)
        if token.type == tokenize.COMMENT
    ]
    tree = ast.parse(text)
    uses_docstring = any(isinstance(node, ast.Name) and node.id == "__doc__" for node in ast.walk(tree))
    for node in ast.walk(tree):
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef, ast.Module)) and ast.get_docstring(node):
            if not (isinstance(node, ast.Module) and uses_docstring):
                lines.append(node.body[0].lineno)
    return lines


def matching(text: str, pattern: str) -> list[int]:
    return [
        text.count("\n", 0, found.start("comment")) + 1
        for found in re.finditer(pattern, text, re.MULTILINE)
        if found["comment"]
    ]


def comments(name: str, text: str) -> list[int]:
    path = Path(name)
    if path.suffix == ".rs":
        return rust(text, name)
    if path.suffix == ".py":
        return python(text)
    if path.suffix in BLOCKS:
        return matching(text, BLOCKS[path.suffix])
    if path.suffix in HASHES or path.name in ("Makefile", "Dockerfile", ".gitignore"):
        return matching(text, HASH)
    return []


def main() -> int:
    listed = subprocess.run(["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"], cwd=ROOT, capture_output=True, text=True, check=True).stdout
    found = [
        f"{name}:{line}"
        for name in listed.split("\0")
        if name and not name.startswith(FIXTURES) and (ROOT / name).is_file()
        for line in comments(name, (ROOT / name).read_bytes().decode("utf-8", "replace"))
    ]
    if found:
        print("comments and docstrings are not allowed:", *found, sep="\n  ", file=sys.stderr)
    return bool(found)


if __name__ == "__main__":
    raise SystemExit(main())
