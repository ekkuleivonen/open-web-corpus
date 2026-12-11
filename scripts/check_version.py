import json
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

MANIFESTS = (
    ("Cargo.toml", "toml", ("workspace", "package", "version")),
    ("desktop/src-tauri/Cargo.toml", "toml", ("package", "version")),
    ("desktop/src-tauri/tauri.conf.json", "json", ("version",)),
    ("desktop/package.json", "json", ("version",)),
)


def read_version(root: Path, rel_path: str, kind: str, keys: tuple[str, ...]) -> str:
    path = root / rel_path
    if kind == "toml":
        data = tomllib.loads(path.read_text(encoding="utf-8"))
    else:
        data = json.loads(path.read_text(encoding="utf-8"))
    current = data
    for key in keys:
        current = current[key]
    if not isinstance(current, str) or not current:
        raise ValueError(f"{rel_path}: version must be a non-empty string")
    return current


def check_versions(root: Path = ROOT) -> str:
    versions = {
        rel_path: read_version(root, rel_path, kind, keys)
        for rel_path, kind, keys in MANIFESTS
    }
    unique = set(versions.values())
    if len(unique) != 1:
        lines = "\n".join(f"  {path}: {ver}" for path, ver in versions.items())
        raise ValueError(f"version mismatch across manifests:\n{lines}")
    return next(iter(unique))


def main() -> int:
    try:
        print(check_versions())
    except (OSError, KeyError, ValueError) as error:
        print(error, file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
