from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
INSTALLERS = ("desktop-install.sh", "headless-install.sh")
ARCHIVES = {
    "owc-${{ matrix.target }}.tar.gz": 1,
    "open-web-corpus-desktop-${{ matrix.target }}.tar.gz": 2,
}


def problems(root: Path = ROOT) -> list[str]:
    public = root / "site" / "public"
    homepage = (public / "index.html").read_text(encoding="utf-8")
    release = (root / ".github" / "workflows" / "release.yml").read_text(encoding="utf-8")
    found = []
    for name in INSTALLERS:
        if f'data-url="https://openwebcorpus.org/{name}"' not in homepage:
            found.append(f"site/public/index.html does not offer {name}")
        if not (public / name).is_file():
            found.append(f"site/public/{name} is missing")
    if f'id="installCmd">curl -fsSL https://openwebcorpus.org/{INSTALLERS[0]} | sh<' not in homepage:
        found.append(f"site/public/index.html does not show the command for {INSTALLERS[0]}")
    for name, builds in ARCHIVES.items():
        if release.count(f'tar -czf "dist-release/{name}"') != builds:
            found.append(f".github/workflows/release.yml does not build {name} {builds} times")
    return found


if __name__ == "__main__":
    raise SystemExit("\n".join(problems()) or 0)
