import re
from pathlib import Path

DESKTOP = Path(__file__).resolve().parent.parent / "desktop"
SCREENS = r'command:\s*"([^"]+)",\s*to:\s*"[^"]+",\s*label:\s*"([^"]+)",\s*icon:\s*\w+,\s*key:\s*"([^"]+)"'
MENU = r'\(\s*"([^"]+)",\s*"([^"]+)",\s*"CmdOrCtrl\+([^"]+)",?\s*\)'


def entries(path: str, start: str, end: str, pattern: str, opening: str) -> list[tuple[str, str, str]]:
    text = (DESKTOP / path).read_text(encoding="utf-8")
    listed = text.split(start, 1)[1].split(end, 1)[0].split("= [", 1)[-1]
    found = re.findall(pattern, listed)
    if not found or len(found) != listed.count(opening):
        raise SystemExit(f"desktop/{path}: could not read every entry after {start!r}")
    return found


if __name__ == "__main__":
    screens = entries("src/app/navigation.ts", "destinations = [", "\n]", SCREENS, "{")
    menu = entries("src-tauri/src/lib.rs", "GO_ITEMS:", "\n];", MENU, "(")
    if screens != menu:
        raise SystemExit(f"the Go menu and the navigation differ:\n  menu: {menu}\n  navigation: {screens}")
