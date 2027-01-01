import argparse
import gzip
import os
import shutil
import subprocess
import tarfile
import tempfile
import urllib.request
import zipfile
from pathlib import Path

DOWNLOADS = "https://storage.googleapis.com/chrome-for-testing-public"

PLATFORMS = {
    "x86_64-unknown-linux-gnu": ("linux64", "linux/amd64"),
    "aarch64-unknown-linux-gnu": ("linux-arm64", "linux/arm64"),
    "x86_64-apple-darwin": ("mac-x64", None),
    "aarch64-apple-darwin": ("mac-arm64", None),
    "x86_64-pc-windows-msvc": ("win64", None),
}

LINUX_BASE = "ubuntu:22.04"

LINUX_PACKAGES = [
    "libglib2.0-0",
    "libnss3",
    "libnspr4",
    "libgbm1",
    "libasound2",
    "libatk1.0-0",
    "libatk-bridge2.0-0",
    "libatspi2.0-0",
    "libdbus-1-3",
    "libexpat1",
    "libxkbcommon0",
    "libx11-6",
    "libxcb1",
    "libxcomposite1",
    "libxdamage1",
    "libxext6",
    "libxfixes3",
    "libxrandr2",
    "libsqlite3-0",
    "fonts-liberation",
    "fonts-dejavu-core",
]

NSS_MODULES = [
    "libsoftokn3.so",
    "libfreebl3.so",
    "libfreeblpriv3.so",
    "libnssckbi.so",
    "libnssdbm3.so",
]

BUNDLE_SCRIPT = r"""
set -eu
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq >/dev/null
apt-get install -y -qq --no-install-recommends {packages} >/dev/null
cd /browser
objects="./chrome-headless-shell $(find . -maxdepth 1 -name '*.so*' -type f)"
for name in {modules}; do
  found=$(find /usr/lib /lib -name "$name" 2>/dev/null | head -n 1)
  [ -n "$found" ] && objects="$objects $found"
done
if ldd $objects 2>&1 | grep 'not found'; then
  echo 'missing libraries after installing packages' >&2
  exit 1
fi
mkdir -p lib fonts
for object in $objects; do
  ldd "$object" | awk '/=> \//{{print $3}}'
  case "$object" in /*) echo "$object" ;; esac
done | sort -u \
  | grep -Ev '/(libc|libm|libdl|libpthread|librt|libresolv|libutil|ld-linux-[a-z0-9-]+)\.so' \
  | while read -r path; do cp -L "$path" lib/; done
find /usr/share/fonts -name '*.ttf' -exec cp {{}} fonts/ \;
chown -R {owner} lib fonts
"""


CLEAN_IMAGES = [
    "debian:stable-slim",
    "debian:12-slim",
    "ubuntu:22.04",
    "ubuntu:24.04",
    "fedora:latest",
]

SMOKE_PAGE = "https://captive.apple.com/"

SMOKE_SCRIPT = f"""
set -e
cd /tmp
cat > /tmp/fonts.conf <<'CONF'
<?xml version="1.0"?>
<!DOCTYPE fontconfig SYSTEM "urn:fontconfig:fonts.dtd">
<fontconfig><dir>/browser/fonts</dir><cachedir>/tmp/fontcache</cachedir></fontconfig>
CONF
export LD_LIBRARY_PATH=/browser/lib FONTCONFIG_FILE=/tmp/fonts.conf
/browser/chrome-headless-shell --no-sandbox --dump-dom {SMOKE_PAGE} 2>/dev/null
/browser/chrome-headless-shell --no-sandbox --window-size=600,200 --screenshot=/tmp/text.png \
  'data:text/html,<p style="font:48px sans-serif">Open Web Corpus</p>' >/dev/null 2>&1
/browser/chrome-headless-shell --no-sandbox --window-size=600,200 --screenshot=/tmp/blank.png \
  'data:text/html,<body></body>' >/dev/null 2>&1
echo "text $(wc -c < /tmp/text.png) blank $(wc -c < /tmp/blank.png)"
"""


def download(url: str, path: Path) -> None:
    with urllib.request.urlopen(url) as response, path.open("wb") as out:
        shutil.copyfileobj(response, out)


def unpack(zip_path: Path, destination: Path) -> None:
    with zipfile.ZipFile(zip_path) as archive:
        for member in archive.infolist():
            name = Path(member.filename)
            relative = Path(*name.parts[1:])
            if not relative.parts or ".." in relative.parts:
                continue
            target = destination / relative
            if member.is_dir():
                target.mkdir(parents=True, exist_ok=True)
                continue
            target.parent.mkdir(parents=True, exist_ok=True)
            with archive.open(member) as source, target.open("wb") as out:
                shutil.copyfileobj(source, out)
            mode = (member.external_attr >> 16) & 0o777
            target.chmod(mode or 0o644)


def bundle_linux(browser: Path, docker_platform: str) -> None:
    owner = f"{os.getuid()}:{os.getgid()}"
    script = BUNDLE_SCRIPT.format(
        packages=" ".join(LINUX_PACKAGES),
        modules=" ".join(NSS_MODULES),
        owner=owner,
    )
    subprocess.run(
        ["docker", "run", "--rm", "--platform", docker_platform,
         "-v", f"{browser}:/browser", LINUX_BASE, "sh", "-c", script],
        check=True,
    )
    for image in CLEAN_IMAGES:
        result = subprocess.run(
            ["docker", "run", "--rm", "--platform", docker_platform, "--user", "1000:1000",
             "-e", "HOME=/tmp", "-v", f"{browser}:/browser:ro", image, "sh", "-c", SMOKE_SCRIPT],
            capture_output=True, text=True,
        )
        if result.returncode != 0 or "Success" not in result.stdout:
            raise SystemExit(f"the bundled browser did not render {SMOKE_PAGE} on {image}: {result.stderr[-500:]}")
        sizes = dict(zip(*[iter(result.stdout.split()[-4:])] * 2))
        if int(sizes.get("text", 0)) < 2 * int(sizes.get("blank", 0)) + 1000:
            raise SystemExit(f"the bundled browser drew no text on {image}: {sizes}")
        print(f"rendered {SMOKE_PAGE} and text on {image}: {sizes}")


def build(version: str, target: str, out_dir: Path) -> Path:
    platform, docker_platform = PLATFORMS[target]
    out_dir.mkdir(parents=True, exist_ok=True)
    archive = out_dir / f"browser-{target}.tar.gz"
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        zip_path = work / "download" / "browser.zip"
        zip_path.parent.mkdir()
        download(f"{DOWNLOADS}/{version}/{platform}/chrome-headless-shell-{platform}.zip", zip_path)
        browser = work / "browser"
        browser.mkdir()
        unpack(zip_path, browser)
        executable = "chrome-headless-shell.exe" if platform == "win64" else "chrome-headless-shell"
        if not (browser / executable).is_file():
            raise SystemExit(f"the {platform} download did not contain {executable}")
        if docker_platform:
            bundle_linux(browser, docker_platform)
        entries = sorted(browser.rglob("*"), key=lambda path: path.relative_to(browser).as_posix())
        with archive.open("wb") as raw, gzip.GzipFile(filename="", mode="wb", fileobj=raw, mtime=0) as gz:
            with tarfile.open(fileobj=gz, mode="w") as tar:
                for path in entries:
                    rel = path.relative_to(browser).as_posix()
                    info = tar.gettarinfo(path, arcname=rel)
                    info.uid = 0
                    info.gid = 0
                    info.uname = ""
                    info.gname = ""
                    info.mtime = 0
                    if platform == "win64":
                        info.mode = 0o755 if info.isdir() else 0o644
                    if info.isfile():
                        with path.open("rb") as source:
                            tar.addfile(info, source)
                    else:
                        tar.addfile(info)
    return archive


def main() -> None:
    parser = argparse.ArgumentParser(description="Build the pinned browser archive for one target.")
    parser.add_argument("version", help="Chrome for Testing version, such as 159.0.8154.112")
    parser.add_argument("target", choices=sorted(PLATFORMS))
    parser.add_argument("out_dir", type=Path)
    args = parser.parse_args()
    print(build(args.version, args.target, args.out_dir))


if __name__ == "__main__":
    main()
