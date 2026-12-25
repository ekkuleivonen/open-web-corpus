from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
INSTALLERS = ("desktop-install.sh", "headless-install.sh")
ARCHIVES = (
    "owc-${{ matrix.target }}.tar.gz",
    "open-web-corpus-desktop-${{ matrix.target }}.tar.gz",
)


def problems(root: Path = ROOT) -> list[str]:
    public = root / "site" / "public"
    homepage = (public / "index.html").read_text(encoding="utf-8")
    release = (root / ".github" / "workflows" / "release.yml").read_text(encoding="utf-8")
    found = []
    for name in INSTALLERS:
        if f"https://openwebcorpus.org/{name}" not in homepage:
            found.append(f"site/public/index.html does not link to {name}")
        if not (public / name).is_file():
            found.append(f"site/public/{name} is missing")
    for name in ARCHIVES:
        if name not in release:
            found.append(f".github/workflows/release.yml does not build {name}")
    return found


if __name__ == "__main__":
    raise SystemExit("\n".join(problems()) or 0)
