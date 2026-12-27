import hashlib
import http.server
import io
import json
import os
import shutil
import socketserver
import subprocess
import tarfile
import tempfile
import threading
import unittest
from pathlib import Path

from scripts.check_version import MANIFESTS, check_versions

ROOT = Path(__file__).resolve().parent.parent.parent
HEADLESS_INSTALL_SH = ROOT / "site" / "public" / "headless-install.sh"
DESKTOP_INSTALL_SH = ROOT / "site" / "public" / "desktop-install.sh"


def make_tar_gz(entries: dict[str, tuple[bytes, int]]) -> bytes:
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w:gz") as tar:
        for name, (body, mode) in entries.items():
            info = tarfile.TarInfo(name)
            info.size = len(body)
            info.mode = mode
            tar.addfile(info, io.BytesIO(body))
    return buf.getvalue()


def make_archive(binary_body: bytes) -> bytes:
    return make_tar_gz({"owc": (binary_body, 0o755)})


def make_macos_desktop_archive(owc_body: bytes) -> bytes:
    return make_tar_gz(
        {
            "Open Web Corpus.app/Contents/Info.plist": (b"<plist/>", 0o644),
            "Open Web Corpus.app/Contents/MacOS/owc-desktop": (b"#!/bin/sh\nexit 0\n", 0o755),
            "Open Web Corpus.app/Contents/MacOS/owc": (owc_body, 0o755),
            "LICENSE": (b"MIT\n", 0o644),
        }
    )


def make_linux_desktop_archive(owc_body: bytes) -> bytes:
    return make_tar_gz(
        {
            "owc-desktop": (b"#!/bin/sh\necho desktop-ok\n", 0o755),
            "owc": (owc_body, 0o755),
            "open-web-corpus.png": (b"\x89PNG\r\n\x1a\n", 0o644),
            "LICENSE": (b"MIT\n", 0o644),
        }
    )


def fake_owc(version: str, log: Path, running: Path, start_fails: bool = False) -> bytes:
    start = "exit 1" if start_fails else f'touch "{running}"; echo "Peer started"'
    return f"""#!/bin/sh
echo "{version} $*" >> "{log}"
case "$*" in
  --version) echo "owc {version}" ;;
  --help) echo "Open Web Corpus: the public web, kept as tables." ;;
  "peer stop")
    [ -e "{running}" ] || {{ echo "owc: peer is not running (sock)" >&2; exit 1; }}
    rm "{running}"
    echo "peer stopped"
    ;;
  "peer start") {start} ;;
esac
""".encode()


def place_owc(path: Path, body: bytes) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(body)
    path.chmod(0o755)


def release(archive_name: str, archive: bytes, bad_checksum: bool = False) -> dict[str, bytes]:
    digest = "0" * 64 if bad_checksum else hashlib.sha256(archive).hexdigest()
    return {
        f"/latest/download/{archive_name}": archive,
        "/latest/download/SHA256SUMS.txt": f"{digest}  {archive_name}\n".encode(),
    }


class StaticServer:
    def __init__(self, files: dict[str, bytes]):
        self.files = files
        self.requests: list[str] = []

        outer = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                outer.requests.append(self.path)
                body = outer.files.get(self.path)
                if body is None:
                    self.send_response(404)
                    self.end_headers()
                    return
                self.send_response(200)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, format, *args):
                pass

        self.httpd = socketserver.TCPServer(("127.0.0.1", 0), Handler)
        self.port = self.httpd.server_address[1]
        self.thread = threading.Thread(target=self.httpd.serve_forever, daemon=True)

    def __enter__(self):
        self.thread.start()
        return self

    def __exit__(self, *args):
        self.httpd.shutdown()
        self.httpd.server_close()

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self.port}"


class VersionCheckTest(unittest.TestCase):
    def test_detects_mismatched_manifest(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp_root = Path(tmp)
            for rel_path, _, _ in MANIFESTS:
                dest = tmp_root / rel_path
                dest.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(ROOT / rel_path, dest)
            pkg_path = tmp_root / "desktop" / "package.json"
            pkg = json.loads(pkg_path.read_text(encoding="utf-8"))
            pkg["version"] = "9.9.9"
            pkg_path.write_text(json.dumps(pkg), encoding="utf-8")
            with self.assertRaises(ValueError):
                check_versions(tmp_root)


class InstallScriptTest(unittest.TestCase):
    def setUp(self):
        home = tempfile.TemporaryDirectory()
        self.addCleanup(home.cleanup)
        self.home = Path(home.name)

    def run_installer(self, env_extra: dict[str, str], args: list[str] | None = None) -> subprocess.CompletedProcess[str]:
        env = os.environ.copy()
        env.pop("ZDOTDIR", None)
        env.pop("XDG_CONFIG_HOME", None)
        env.update(
            {
                "HOME": str(self.home),
                "SHELL": "/bin/bash",
                "OWC_SYSTEM_APP_DIR": str(self.home / "SystemApplications"),
            }
        )
        env.update(env_extra)
        return subprocess.run(
            ["sh", str(HEADLESS_INSTALL_SH), *(args or [])],
            env=env,
            capture_output=True,
            text=True,
        )

    def upgrade(self, new_owc: bytes, old_owc: bytes | None = None, bad_checksum: bool = False, env_extra: dict[str, str] | None = None):
        install_dir = self.home / ".local" / "bin"
        if old_owc is not None:
            place_owc(install_dir / "owc", old_owc)
        files = release("owc-x86_64-unknown-linux-gnu.tar.gz", make_archive(new_owc), bad_checksum)
        with StaticServer(files) as server:
            result = self.run_installer(
                {
                    "OWC_BASE_URL": server.url,
                    "OWC_INSTALL_DIR": str(install_dir),
                    "OWC_OS": "Linux",
                    "OWC_ARCH": "x86_64",
                    "PATH": f"{install_dir}:{os.environ['PATH']}",
                    **(env_extra or {}),
                }
            )
        return result, install_dir / "owc"

    def calls(self) -> list[str]:
        log = self.home / "calls"
        return log.read_text().splitlines() if log.exists() else []

    def test_installs_the_browser_with_the_new_owc_before_replacing_it(self):
        log, running = self.home / "calls", self.home / "running"
        result, _ = self.upgrade(fake_owc("0.1.20", log, running))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.calls(), ["0.1.20 --version", "0.1.20 browser install"])

    def test_upgrade_stops_a_running_peer_and_starts_it_on_the_new_version(self):
        log, running = self.home / "calls", self.home / "running"
        running.touch()
        result, owc = self.upgrade(fake_owc("0.1.20", log, running), fake_owc("0.1.19", log, running))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            self.calls(),
            [
                "0.1.20 --version",
                "0.1.19 --version",
                "0.1.19 --help",
                "0.1.20 browser install",
                "0.1.19 peer stop",
                "0.1.20 peer start",
            ],
        )
        self.assertTrue(running.exists())
        self.assertIn("Stopped the peer to upgrade it.", result.stdout)
        self.assertIn("owc 0.1.20\nStarting the peer again...\nPeer started", result.stdout)
        out = subprocess.run([str(owc), "--version"], capture_output=True, text=True, check=True)
        self.assertEqual(out.stdout.strip(), "owc 0.1.20")

    def test_upgrade_leaves_a_stopped_peer_stopped(self):
        log, running = self.home / "calls", self.home / "running"
        result, _ = self.upgrade(fake_owc("0.1.20", log, running), fake_owc("0.1.19", log, running))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn("0.1.20 peer start", self.calls())
        self.assertFalse(running.exists())
        self.assertNotIn("Starting the peer", result.stdout)

    def test_install_into_an_empty_folder_as_the_app_does_touches_no_peer(self):
        log, running = self.home / "calls", self.home / "running"
        running.touch()
        result, _ = self.upgrade(fake_owc("0.1.20", log, running), env_extra={"OWC_NO_BROWSER": "1"})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.calls(), ["0.1.20 --version"])
        self.assertTrue(running.exists())

    def test_a_bad_first_download_installs_nothing(self):
        log, running = self.home / "calls", self.home / "running"
        for new_owc, bad_checksum in [(fake_owc("0.1.20", log, running), True), (b"#!/bin/sh\nexit 23\n", False)]:
            with self.subTest(bad_checksum=bad_checksum):
                result, owc = self.upgrade(new_owc, bad_checksum=bad_checksum)
                self.assertNotEqual(result.returncode, 0)
                self.assertFalse(owc.exists())

    def test_a_bad_download_leaves_the_peer_running_on_the_old_version(self):
        log, running = self.home / "calls", self.home / "running"
        running.touch()
        for new_owc, bad_checksum, said in [
            (fake_owc("0.1.20", log, running), True, "checksum mismatch"),
            (b"#!/bin/sh\nexit 23\n", False, "could not run"),
        ]:
            with self.subTest(said=said):
                result, owc = self.upgrade(new_owc, fake_owc("0.1.19", log, running), bad_checksum)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(said, result.stderr)
                self.assertNotIn("0.1.19 peer stop", self.calls())
                self.assertTrue(running.exists())
                out = subprocess.run([str(owc), "--version"], capture_output=True, text=True, check=True)
                self.assertEqual(out.stdout.strip(), "owc 0.1.19")

    def test_a_peer_that_will_not_stop_keeps_the_old_version(self):
        log, running = self.home / "calls", self.home / "running"
        stuck = (
            b'#!/bin/sh\n'
            b'case "$*" in\n'
            b'  --version) echo "owc 0.1.19" ;;\n'
            b'  --help) echo "Open Web Corpus" ;;\n'
            b'  "peer stop") echo "owc: peer control socket is unresponsive" >&2; exit 1 ;;\n'
            b'esac\n'
        )
        result, owc = self.upgrade(fake_owc("0.1.20", log, running), stuck)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("could not stop the running peer, so nothing was replaced: owc: peer control socket is unresponsive", result.stderr)
        out = subprocess.run([str(owc), "--version"], capture_output=True, text=True, check=True)
        self.assertEqual(out.stdout.strip(), "owc 0.1.19")

    def test_a_peer_that_does_not_start_again_is_reported(self):
        log, running = self.home / "calls", self.home / "running"
        running.touch()
        result, owc = self.upgrade(fake_owc("0.1.20", log, running, start_fails=True), fake_owc("0.1.19", log, running))
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(f'the peer did not start again. Start it with: "{owc}" peer start', result.stderr)
        out = subprocess.run([str(owc), "--version"], capture_output=True, text=True, check=True)
        self.assertEqual(out.stdout.strip(), "owc 0.1.20")

    def test_keeps_owc_when_the_browser_cannot_be_installed(self):
        archive = make_archive(b'#!/bin/sh\n[ "$1" = browser ] && exit 1\necho \'owc 0.1.0\'\n')
        digest = hashlib.sha256(archive).hexdigest()
        sums = f"{digest}  owc-x86_64-unknown-linux-gnu.tar.gz\n".encode("utf-8")
        files = {
            "/latest/download/owc-x86_64-unknown-linux-gnu.tar.gz": archive,
            "/latest/download/SHA256SUMS.txt": sums,
        }
        with StaticServer(files) as server, tempfile.TemporaryDirectory() as tmp:
            install_dir = Path(tmp) / "bin"
            result = self.run_installer(
                {
                    "OWC_BASE_URL": server.url,
                    "OWC_INSTALL_DIR": str(install_dir),
                    "OWC_OS": "Linux",
                    "OWC_ARCH": "x86_64",
                }
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("browser for this release is not installed yet", result.stderr)
            self.assertTrue((install_dir / "owc").is_file())

    def test_normalizes_pinned_version_tag(self):
        archive = make_archive(b"#!/bin/sh\necho 'owc 0.2.0'\n")
        digest = hashlib.sha256(archive).hexdigest()
        sums = f"{digest}  owc-aarch64-apple-darwin.tar.gz\n".encode("utf-8")
        files = {
            "/download/v0.2.0/owc-aarch64-apple-darwin.tar.gz": archive,
            "/download/v0.2.0/SHA256SUMS.txt": sums,
        }
        with StaticServer(files) as server, tempfile.TemporaryDirectory() as tmp:
            install_dir = Path(tmp) / "bin"
            result = self.run_installer(
                {
                    "OWC_BASE_URL": server.url,
                    "OWC_INSTALL_DIR": str(install_dir),
                    "OWC_VERSION": "0.2.0",
                    "OWC_OS": "Darwin",
                    "OWC_ARCH": "arm64",
                }
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("/download/v0.2.0/owc-aarch64-apple-darwin.tar.gz", server.requests)

    def test_rejects_unsupported_platform(self):
        with tempfile.TemporaryDirectory() as tmp:
            result = self.run_installer(
                {
                    "OWC_INSTALL_DIR": str(Path(tmp) / "bin"),
                    "OWC_OS": "Plan9",
                    "OWC_ARCH": "x86_64",
                }
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("unsupported operating system", result.stderr)

    def install_latest(self, install_dir: Path, env_extra: dict[str, str]) -> subprocess.CompletedProcess[str]:
        archive = make_archive(
            b'#!/bin/sh\ncase "$*" in --version) echo "owc 0.1.0";; --help) echo "Open Web Corpus";; "peer stop") echo "owc: peer is not running" >&2; exit 1;; esac\n'
        )
        digest = hashlib.sha256(archive).hexdigest()
        sums = f"{digest}  owc-x86_64-unknown-linux-gnu.tar.gz\n".encode("utf-8")
        files = {
            "/latest/download/owc-x86_64-unknown-linux-gnu.tar.gz": archive,
            "/latest/download/SHA256SUMS.txt": sums,
        }
        with StaticServer(files) as server:
            return self.run_installer(
                {
                    "OWC_BASE_URL": server.url,
                    "OWC_INSTALL_DIR": str(install_dir),
                    "OWC_OS": "Linux",
                    "OWC_ARCH": "x86_64",
                    **env_extra,
                }
            )

    def test_adds_install_dir_to_path_once_for_new_terminals(self):
        install_dir = self.home / ".local" / "bin"
        for _ in range(2):
            result = self.install_latest(install_dir, {})
            self.assertEqual(result.returncode, 0, result.stderr)
        bashrc = self.home / ".bashrc"
        self.assertEqual(bashrc.read_text().count("Added by the OWC installer"), 1)
        self.assertIn(f'. "{bashrc}"', result.stdout)
        for _ in range(2):
            out = subprocess.run(
                ["sh", "-c", f'. "{bashrc}"; . "{bashrc}"; printf "%s" "$PATH"; owc --version'],
                env={"PATH": "/usr/bin:/bin", "HOME": str(self.home)},
                capture_output=True,
                text=True,
                check=True,
            )
        self.assertEqual(out.stdout.count(str(install_dir)), 1)
        self.assertTrue(out.stdout.endswith("owc 0.1.0\n"))

    def test_uses_the_startup_file_of_the_users_shell(self):
        install_dir = self.home / "bin"
        cases = [
            ({"SHELL": "/bin/zsh"}, self.home / ".zshrc"),
            ({"SHELL": "/usr/bin/fish"}, self.home / ".config" / "fish" / "conf.d" / "owc.fish"),
            ({"SHELL": "/bin/bash", "OWC_OS": "Darwin", "OWC_ARCH": "arm64"}, self.home / ".bash_profile"),
            ({"SHELL": "/bin/dash"}, self.home / ".profile"),
        ]
        for env, startup in cases:
            with self.subTest(startup=startup.name):
                if env.get("OWC_OS") == "Darwin":
                    archive = make_archive(
                        b'#!/bin/sh\ncase "$*" in --version) echo "owc 0.1.0";; --help) echo "Open Web Corpus";; "peer stop") echo "owc: peer is not running" >&2; exit 1;; esac\n'
                    )
                    digest = hashlib.sha256(archive).hexdigest()
                    files = {
                        "/latest/download/owc-aarch64-apple-darwin.tar.gz": archive,
                        "/latest/download/SHA256SUMS.txt": f"{digest}  owc-aarch64-apple-darwin.tar.gz\n".encode(),
                    }
                    with StaticServer(files) as server:
                        result = self.run_installer({"OWC_BASE_URL": server.url, "OWC_INSTALL_DIR": str(install_dir), **env})
                else:
                    result = self.install_latest(install_dir, env)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn(str(install_dir), startup.read_text())
        self.assertIn(f'fish_add_path -g "{install_dir}"', (self.home / ".config" / "fish" / "conf.d" / "owc.fish").read_text())

    def test_leaves_startup_files_alone_when_already_on_path(self):
        install_dir = self.home / "bin"
        result = self.install_latest(install_dir, {"PATH": f"{install_dir}:{os.environ['PATH']}"})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual([p.name for p in self.home.iterdir()], ["bin"])
        self.assertNotIn("PATH", result.stdout)

    def test_headless_does_not_overwrite_an_unrelated_owc_binary(self):
        log, running = self.home / "calls", self.home / "running"
        install_dir = self.home / ".local" / "bin"
        unrelated = b'#!/bin/sh\necho "unrelated $*" >> "' + str(log).encode() + b'"\necho "other-tool 2.0"\n'
        result, owc = self.upgrade(fake_owc("0.1.20", log, running), unrelated)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("not Open Web Corpus", result.stderr)
        self.assertNotIn("unrelated peer stop", self.calls())
        out = subprocess.run([str(owc), "--version"], capture_output=True, text=True, check=True)
        self.assertEqual(out.stdout.strip(), "other-tool 2.0")

        owc.unlink()
        os.symlink("/nonexistent/other-tool", owc)
        result, _ = self.upgrade(fake_owc("0.1.20", log, running))
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("not Open Web Corpus", result.stderr)
        self.assertEqual(os.readlink(owc), "/nonexistent/other-tool")

        owc.unlink()
        owc.mkdir()
        result, _ = self.upgrade(fake_owc("0.1.20", log, running))
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("not Open Web Corpus", result.stderr)
        self.assertTrue(owc.is_dir())

    def test_headless_supports_no_path_and_path_only_modes(self):
        install_dir = self.home / ".local" / "bin"
        result = self.install_latest(install_dir, {"OWC_NO_PATH": "1", "PATH": "/usr/bin:/bin"})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse((self.home / ".bashrc").exists())
        self.assertNotIn("PATH", result.stdout)

        for shell, startup in [
            ("/bin/bash", self.home / ".bashrc"),
            ("/bin/zsh", self.home / ".zshrc"),
            ("/usr/bin/fish", self.home / ".config" / "fish" / "conf.d" / "owc.fish"),
        ]:
            with self.subTest(shell=shell):
                for _ in range(2):
                    res = self.run_installer(
                        {"OWC_INSTALL_DIR": str(install_dir), "OWC_OS": "Linux", "SHELL": shell, "PATH": "/usr/bin:/bin"},
                        ["--path-only"],
                    )
                    self.assertEqual(res.returncode, 0, res.stderr)
                self.assertEqual(startup.read_text().count("Added by the OWC installer"), 1)
                self.assertIn(str(install_dir), startup.read_text())

    def test_headless_uninstall_removes_owc_and_protects_unrelated_programs(self):
        install_dir = self.home / ".local" / "bin"
        result = self.install_latest(install_dir, {"PATH": f"{install_dir}:{os.environ['PATH']}"})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue((install_dir / "owc").is_file())

        removed = self.run_installer({"OWC_INSTALL_DIR": str(install_dir), "OWC_OS": "Linux"}, ["--uninstall"])
        self.assertEqual(removed.returncode, 0, removed.stderr)
        self.assertFalse((install_dir / "owc").exists())

        place_owc(install_dir / "owc", b"#!/bin/sh\necho 'other-tool 1.0'\n")
        kept = self.run_installer({"OWC_INSTALL_DIR": str(install_dir), "OWC_OS": "Linux"}, ["--uninstall"])
        self.assertNotEqual(kept.returncode, 0)
        self.assertIn("not Open Web Corpus", kept.stderr)
        self.assertTrue((install_dir / "owc").is_file())


class DesktopInstallScriptTest(unittest.TestCase):
    def setUp(self):
        home = tempfile.TemporaryDirectory()
        self.addCleanup(home.cleanup)
        self.home = Path(home.name)

    def run_installer(self, env_extra: dict[str, str], args: list[str] | None = None) -> subprocess.CompletedProcess[str]:
        env = os.environ.copy()
        env.pop("XDG_DATA_HOME", None)
        env.pop("ZDOTDIR", None)
        env.pop("XDG_CONFIG_HOME", None)
        env.update(
            {
                "HOME": str(self.home),
                "SHELL": "/bin/bash",
                "OWC_SYSTEM_APP_DIR": str(self.home / "SystemApplications"),
            }
        )
        env.update(env_extra)
        return subprocess.run(
            ["sh", str(DESKTOP_INSTALL_SH), *(args or [])],
            env=env,
            capture_output=True,
            text=True,
        )

    def run_headless(self, env_extra: dict[str, str], args: list[str] | None = None) -> subprocess.CompletedProcess[str]:
        env = os.environ.copy()
        env.pop("XDG_DATA_HOME", None)
        env.pop("ZDOTDIR", None)
        env.pop("XDG_CONFIG_HOME", None)
        env.update(
            {
                "HOME": str(self.home),
                "SHELL": "/bin/bash",
                "OWC_SYSTEM_APP_DIR": str(self.home / "SystemApplications"),
            }
        )
        env.update(env_extra)
        return subprocess.run(
            ["sh", str(HEADLESS_INSTALL_SH), *(args or [])],
            env=env,
            capture_output=True,
            text=True,
        )

    def install_macos(self, new_owc: bytes, old_owc: bytes | None = None, env_extra: dict[str, str] | None = None):
        app_dir = self.home / "Applications"
        owc = app_dir / "Open Web Corpus.app" / "Contents" / "MacOS" / "owc"
        if old_owc is not None:
            place_owc(owc, old_owc)
        files = release("open-web-corpus-desktop-aarch64-apple-darwin.tar.gz", make_macos_desktop_archive(new_owc))
        with StaticServer(files) as server:
            result = self.run_installer(
                {
                    "OWC_BASE_URL": server.url,
                    "OWC_APP_DIR": str(app_dir),
                    "OWC_OS": "Darwin",
                    "OWC_ARCH": "arm64",
                    **(env_extra or {}),
                }
            )
        return result, owc

    def install_linux(self, new_owc: bytes, old_owc: bytes | None = None, bad_checksum: bool = False, env_extra: dict[str, str] | None = None):
        desktop_dir = self.home / "lib" / "open-web-corpus"
        if old_owc is not None:
            place_owc(desktop_dir / "owc", old_owc)
        archive = make_linux_desktop_archive(new_owc)
        files = release("open-web-corpus-desktop-x86_64-unknown-linux-gnu.tar.gz", archive, bad_checksum)
        with StaticServer(files) as server:
            result = self.run_installer(
                {
                    "OWC_BASE_URL": server.url,
                    "OWC_DESKTOP_DIR": str(desktop_dir),
                    "OWC_INSTALL_DIR": str(self.home / "bin"),
                    "XDG_DATA_HOME": str(self.home / "share"),
                    "OWC_OS": "Linux",
                    "OWC_ARCH": "x86_64",
                    **(env_extra or {}),
                }
            )
        return result, desktop_dir

    def calls(self) -> list[str]:
        log = self.home / "calls"
        return log.read_text().splitlines() if log.exists() else []

    def app_open(self, process_name: str = "owc-desktop") -> dict[str, str]:
        fake_bin = self.home / "fake-bin"
        place_owc(
            fake_bin / "pgrep",
            f'#!/bin/sh\ncase "$*" in *"-x {process_name}") exit 0 ;; *) exit 1 ;; esac\n'.encode(),
        )
        return {"PATH": f"{fake_bin}:{os.environ['PATH']}"}

    def app_open_without_pgrep(self, process_name: str = "open-web-corpus") -> dict[str, str]:
        fake_bin = self.home / "no-pgrep-bin"
        fake_bin.mkdir(parents=True, exist_ok=True)
        for tool in (
            "sh",
            "awk",
            "cat",
            "id",
            "rm",
            "rmdir",
            "dirname",
            "basename",
            "head",
            "readlink",
            "mv",
            "ln",
            "mkdir",
            "cp",
            "chmod",
            "tar",
            "gzip",
            "mktemp",
            "curl",
            "wget",
            "sha256sum",
            "shasum",
            "grep",
            "tr",
            "sed",
            "uname",
        ):
            found = shutil.which(tool)
            if found and not (fake_bin / tool).exists():
                os.symlink(found, fake_bin / tool)
        place_owc(fake_bin / "ps", f'#!/bin/sh\necho "{process_name}"\n'.encode())
        return {"PATH": str(fake_bin)}

    def test_installs_verified_macos_app_and_browser(self):
        log, running = self.home / "calls", self.home / "running"
        result, owc = self.install_macos(fake_owc("0.1.20", log, running))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(owc.is_file())
        owc_link = self.home / ".local" / "bin" / "owc"
        self.assertTrue(owc_link.is_symlink())
        self.assertEqual(owc_link.resolve(), owc.resolve())
        self.assertEqual(self.calls(), ["0.1.20 --version", "0.1.20 browser install", "0.1.20 peer stop"])
        out = subprocess.run([str(owc_link), "--version"], capture_output=True, text=True, check=True)
        self.assertEqual(out.stdout.strip(), "owc 0.1.20")

    def test_installs_verified_linux_app_launcher_and_browser(self):
        log, running = self.home / "calls", self.home / "running"
        result, desktop_dir = self.install_linux(fake_owc("0.1.20", log, running))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue((desktop_dir / "owc-desktop").is_file())
        self.assertTrue((desktop_dir / "owc").is_file())
        bin_dir, data_home = self.home / "bin", self.home / "share"
        self.assertEqual((bin_dir / "open-web-corpus").resolve(), (desktop_dir / "owc-desktop").resolve())
        self.assertTrue((bin_dir / "owc").is_symlink())
        self.assertEqual((bin_dir / "owc").resolve(), (desktop_dir / "owc").resolve())
        self.assertTrue((data_home / "icons" / "hicolor" / "128x128" / "apps" / "open-web-corpus.png").is_file())
        desktop_entry = (data_home / "applications" / "open-web-corpus.desktop").read_text(encoding="utf-8")
        self.assertIn(f'Exec="{desktop_dir}/owc-desktop"', desktop_entry)
        self.assertEqual(self.calls(), ["0.1.20 --version", "0.1.20 browser install", "0.1.20 peer stop"])
        self.assertNotIn("Quit it and open it again", result.stdout)
        out = subprocess.run([str(bin_dir / "owc"), "--version"], capture_output=True, text=True, check=True)
        self.assertEqual(out.stdout.strip(), "owc 0.1.20")

    def test_macos_reinstall_restarts_a_peer_whose_app_is_gone(self):
        log, running = self.home / "calls", self.home / "running"
        running.touch()
        result, _ = self.install_macos(fake_owc("0.1.20", log, running))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.calls()[-2:], ["0.1.20 peer stop", "0.1.20 peer start"])
        self.assertTrue(running.exists())

    def test_a_peer_that_cannot_be_verified_blocks_the_install(self):
        log, running = self.home / "calls", self.home / "running"
        running.touch()
        refuses = fake_owc("0.1.20", log, running).replace(b'    rm "', b'    echo "wrong peer" >&2; exit 1; rm "')
        result, owc = self.install_macos(refuses)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("nothing was replaced: wrong peer", result.stderr)
        self.assertEqual(list(owc.parents[3].iterdir()), [])
        self.assertTrue(running.exists())

    def test_macos_upgrade_restarts_a_running_peer_and_asks_to_reopen_the_app(self):
        log, running = self.home / "calls", self.home / "running"
        running.touch()
        result, owc = self.install_macos(fake_owc("0.1.20", log, running), fake_owc("0.1.19", log, running), self.app_open())
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            self.calls(),
            ["0.1.20 --version", "0.1.20 browser install", "0.1.20 peer stop", "0.1.20 peer start"],
        )
        self.assertTrue(running.exists())
        self.assertIn("Open Web Corpus is open. Quit it and open it again to use the new version.", result.stdout)
        out = subprocess.run([str(owc), "--version"], capture_output=True, text=True, check=True)
        self.assertEqual(out.stdout.strip(), "owc 0.1.20")

    def test_linux_upgrade_restarts_a_running_peer(self):
        log, running = self.home / "calls", self.home / "running"
        running.touch()
        result, desktop_dir = self.install_linux(fake_owc("0.1.20", log, running), fake_owc("0.1.19", log, running))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            self.calls(),
            ["0.1.20 --version", "0.1.20 browser install", "0.1.20 peer stop", "0.1.20 peer start"],
        )
        self.assertTrue(running.exists())
        out = subprocess.run([str(desktop_dir / "owc"), "--version"], capture_output=True, text=True, check=True)
        self.assertEqual(out.stdout.strip(), "owc 0.1.20")

    def test_linux_upgrade_leaves_a_stopped_peer_stopped(self):
        log, running = self.home / "calls", self.home / "running"
        result, _ = self.install_linux(fake_owc("0.1.20", log, running), fake_owc("0.1.19", log, running))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn("0.1.20 peer start", self.calls())
        self.assertFalse(running.exists())

    def test_a_bad_desktop_download_leaves_the_peer_running_on_the_old_version(self):
        log, running = self.home / "calls", self.home / "running"
        running.touch()
        result, desktop_dir = self.install_linux(
            fake_owc("0.1.20", log, running), fake_owc("0.1.19", log, running), bad_checksum=True
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("checksum mismatch", result.stderr)
        self.assertEqual(self.calls(), [])
        self.assertTrue(running.exists())
        out = subprocess.run([str(desktop_dir / "owc"), "--version"], capture_output=True, text=True, check=True)
        self.assertEqual(out.stdout.strip(), "owc 0.1.19")

    def test_rejects_unrunnable_desktop_owc_without_replacing_existing(self):
        archive = make_macos_desktop_archive(b"#!/bin/sh\nexit 17\n")
        digest = hashlib.sha256(archive).hexdigest()
        sums = f"{digest}  open-web-corpus-desktop-aarch64-apple-darwin.tar.gz\n".encode("utf-8")
        files = {
            "/latest/download/open-web-corpus-desktop-aarch64-apple-darwin.tar.gz": archive,
            "/latest/download/SHA256SUMS.txt": sums,
        }
        with StaticServer(files) as server, tempfile.TemporaryDirectory() as tmp:
            app_dir = Path(tmp) / "Applications"
            existing_owc = app_dir / "Open Web Corpus.app" / "Contents" / "MacOS" / "owc"
            existing_owc.parent.mkdir(parents=True)
            existing_owc.write_bytes(b"#!/bin/sh\necho 'owc 0.1.18'\n")
            existing_owc.chmod(0o755)
            result = self.run_installer(
                {
                    "OWC_BASE_URL": server.url,
                    "OWC_APP_DIR": str(app_dir),
                    "OWC_OS": "Darwin",
                    "OWC_ARCH": "arm64",
                }
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("could not run", result.stderr)
            out = subprocess.run([str(existing_owc), "--version"], capture_output=True, text=True, check=True)
            self.assertEqual(out.stdout.strip(), "owc 0.1.18")

    def test_rejects_missing_linux_shared_libraries_without_installing(self):
        archive = make_linux_desktop_archive(b"#!/bin/sh\necho 'owc 0.1.19'\n")
        digest = hashlib.sha256(archive).hexdigest()
        sums = f"{digest}  open-web-corpus-desktop-x86_64-unknown-linux-gnu.tar.gz\n".encode("utf-8")
        files = {
            "/latest/download/open-web-corpus-desktop-x86_64-unknown-linux-gnu.tar.gz": archive,
            "/latest/download/SHA256SUMS.txt": sums,
        }
        with StaticServer(files) as server, tempfile.TemporaryDirectory() as tmp:
            fake_bin = Path(tmp) / "fake-bin"
            fake_bin.mkdir()
            fake_ldd = fake_bin / "ldd"
            fake_ldd.write_text("#!/bin/sh\nprintf '\\tlibwebkit2gtk-4.1.so.0 => not found\\n'\n", encoding="utf-8")
            fake_ldd.chmod(0o755)
            desktop_dir = Path(tmp) / "lib" / "open-web-corpus"
            result = self.run_installer(
                {
                    "OWC_BASE_URL": server.url,
                    "OWC_DESKTOP_DIR": str(desktop_dir),
                    "OWC_OS": "Linux",
                    "OWC_ARCH": "x86_64",
                    "PATH": f"{fake_bin}:{os.environ['PATH']}",
                }
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("libwebkit2gtk-4.1.so.0", result.stderr)
            self.assertFalse(desktop_dir.exists())

    def test_keeps_desktop_app_when_browser_cannot_be_installed(self):
        archive = make_linux_desktop_archive(b'#!/bin/sh\n[ "$1" = browser ] && exit 1\necho \'owc 0.1.19\'\n')
        digest = hashlib.sha256(archive).hexdigest()
        sums = f"{digest}  open-web-corpus-desktop-x86_64-unknown-linux-gnu.tar.gz\n".encode("utf-8")
        files = {
            "/latest/download/open-web-corpus-desktop-x86_64-unknown-linux-gnu.tar.gz": archive,
            "/latest/download/SHA256SUMS.txt": sums,
        }
        with StaticServer(files) as server, tempfile.TemporaryDirectory() as tmp:
            desktop_dir = Path(tmp) / "lib" / "open-web-corpus"
            result = self.run_installer(
                {
                    "OWC_BASE_URL": server.url,
                    "OWC_DESKTOP_DIR": str(desktop_dir),
                    "OWC_INSTALL_DIR": str(Path(tmp) / "bin"),
                    "XDG_DATA_HOME": str(Path(tmp) / "share"),
                    "OWC_OS": "Linux",
                    "OWC_ARCH": "x86_64",
                }
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("browser for this release is not installed yet", result.stderr)
            self.assertTrue((desktop_dir / "owc-desktop").is_file())

    def test_desktop_adds_install_dir_to_path_for_bash_zsh_and_fish(self):
        log, running = self.home / "calls", self.home / "running"
        linux_bin = self.home / "bin"
        for shell, startup in [
            ("/bin/bash", self.home / ".bashrc"),
            ("/bin/zsh", self.home / ".zshrc"),
            ("/usr/bin/fish", self.home / ".config" / "fish" / "conf.d" / "owc.fish"),
            ("/bin/dash", self.home / ".profile"),
        ]:
            with self.subTest(os="Linux", shell=shell):
                for _ in range(2):
                    result, _ = self.install_linux(
                        fake_owc("0.1.20", log, running),
                        env_extra={"SHELL": shell, "PATH": f"/usr/bin:/bin:{os.environ['PATH']}"},
                    )
                    self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(startup.read_text().count("Added by the OWC installer"), 1)
                self.assertIn(str(linux_bin), startup.read_text())
                self.assertIn("To use owc, open a new terminal", result.stdout)
                if shell.endswith("fish"):
                    self.assertIn(f'fish_add_path -g "{linux_bin}"', startup.read_text())
                else:
                    self.assertIn(f'. "{startup}"', result.stdout)
                    out = subprocess.run(
                        ["sh", "-c", f'. "{startup}"; owc --version'],
                        env={"PATH": "/usr/bin:/bin", "HOME": str(self.home)},
                        capture_output=True,
                        text=True,
                        check=True,
                    )
                    self.assertEqual(out.stdout.strip(), "owc 0.1.20")

        macos_bin = self.home / ".local" / "bin"
        for shell, startup in [
            ("/bin/bash", self.home / ".bash_profile"),
            ("/bin/zsh", self.home / ".zshrc"),
            ("/usr/bin/fish", self.home / ".config" / "fish" / "conf.d" / "owc.fish"),
        ]:
            with self.subTest(os="Darwin", shell=shell):
                result, _ = self.install_macos(
                    fake_owc("0.1.20", log, running),
                    env_extra={"SHELL": shell, "PATH": f"/usr/bin:/bin:{os.environ['PATH']}"},
                )
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn(str(macos_bin), startup.read_text())
                self.assertIn("To use owc, open a new terminal", result.stdout)

        result, _ = self.install_linux(
            fake_owc("0.1.20", log, running),
            env_extra={"SHELL": "/bin/bash", "PATH": f"{linux_bin}:{os.environ['PATH']}"},
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn("To use owc, open a new terminal", result.stdout)

    def test_headless_to_desktop_replaces_owc_with_link_and_keeps_one_version(self):
        for platform in ("Linux", "Darwin"):
            with self.subTest(platform=platform):
                home = tempfile.TemporaryDirectory()
                self.addCleanup(home.cleanup)
                self.home = Path(home.name)
                log, running = self.home / "calls", self.home / "running"
                bin_dir = self.home / ("bin" if platform == "Linux" else ".local/bin")
                target = "x86_64-unknown-linux-gnu" if platform == "Linux" else "aarch64-apple-darwin"
                arch = "x86_64" if platform == "Linux" else "arm64"

                files = release(f"owc-{target}.tar.gz", make_archive(fake_owc("0.1.19", log, running)))
                with StaticServer(files) as server:
                    res = self.run_headless(
                        {
                            "OWC_BASE_URL": server.url,
                            "OWC_INSTALL_DIR": str(bin_dir),
                            "OWC_OS": platform,
                            "OWC_ARCH": arch,
                            "PATH": f"{bin_dir}:{os.environ['PATH']}",
                        }
                    )
                self.assertEqual(res.returncode, 0, res.stderr)
                owc_link = bin_dir / "owc"
                self.assertFalse(owc_link.is_symlink())
                running.touch()

                if platform == "Linux":
                    res, desktop_dir = self.install_linux(
                        fake_owc("0.1.20", log, running),
                        env_extra={"PATH": f"{bin_dir}:{os.environ['PATH']}"},
                    )
                    bundled = desktop_dir / "owc"
                else:
                    res, bundled = self.install_macos(
                        fake_owc("0.1.20", log, running),
                        env_extra={"PATH": f"{bin_dir}:{os.environ['PATH']}"},
                    )
                self.assertEqual(res.returncode, 0, res.stderr)
                self.assertTrue(owc_link.is_symlink())
                self.assertEqual(owc_link.resolve(), bundled.resolve())
                self.assertTrue(running.exists())
                self.assertEqual(
                    self.calls()[-4:],
                    ["0.1.20 peer stop", "0.1.19 --version", "0.1.19 --help", "0.1.20 peer start"],
                )
                out = subprocess.run([str(owc_link), "--version"], capture_output=True, text=True, check=True)
                self.assertEqual(out.stdout.strip(), "owc 0.1.20")

    def test_headless_refuses_when_desktop_is_installed_and_succeeds_after_uninstall(self):
        for platform in ("Linux", "Darwin"):
            with self.subTest(platform=platform):
                home = tempfile.TemporaryDirectory()
                self.addCleanup(home.cleanup)
                self.home = Path(home.name)
                log, running = self.home / "calls", self.home / "running"
                bin_dir = self.home / ("bin" if platform == "Linux" else ".local/bin")
                target = "x86_64-unknown-linux-gnu" if platform == "Linux" else "aarch64-apple-darwin"
                arch = "x86_64" if platform == "Linux" else "arm64"

                if platform == "Linux":
                    res, desktop_root = self.install_linux(
                        fake_owc("0.1.19", log, running),
                        env_extra={"PATH": f"{bin_dir}:{os.environ['PATH']}"},
                    )
                    uninstall_env = {
                        "OWC_INSTALL_DIR": str(bin_dir),
                        "XDG_DATA_HOME": str(self.home / "share"),
                        "OWC_OS": "Linux",
                    }
                else:
                    res, bundled = self.install_macos(
                        fake_owc("0.1.19", log, running),
                        env_extra={"PATH": f"{bin_dir}:{os.environ['PATH']}"},
                    )
                    desktop_root = bundled.parents[2]
                    uninstall_env = {
                        "OWC_APP_DIR": str(self.home / "Applications"),
                        "OWC_INSTALL_DIR": str(bin_dir),
                        "OWC_OS": "Darwin",
                    }
                self.assertEqual(res.returncode, 0, res.stderr)
                owc_path = bin_dir / "owc"
                self.assertTrue(owc_path.is_symlink())
                running.touch()

                files = release(f"owc-{target}.tar.gz", make_archive(fake_owc("0.1.20", log, running)))
                with StaticServer(files) as server:
                    res = self.run_headless(
                        {
                            "OWC_BASE_URL": server.url,
                            "OWC_INSTALL_DIR": str(bin_dir),
                            "XDG_DATA_HOME": str(self.home / "share"),
                            "OWC_OS": platform,
                            "OWC_ARCH": arch,
                            "PATH": f"{bin_dir}:{os.environ['PATH']}",
                        }
                    )
                self.assertNotEqual(res.returncode, 0)
                self.assertIn("desktop app is already installed", res.stderr)
                self.assertIn("desktop-install.sh --uninstall", res.stderr)
                self.assertTrue(owc_path.is_symlink())
                self.assertTrue(desktop_root.exists())
                self.assertTrue(running.exists())

                uninstalled = self.run_installer(uninstall_env, ["--uninstall"])
                self.assertEqual(uninstalled.returncode, 0, uninstalled.stderr)
                self.assertFalse(desktop_root.exists())
                self.assertFalse(owc_path.is_symlink())
                self.assertFalse(running.exists())

                with StaticServer(files) as server:
                    res = self.run_headless(
                        {
                            "OWC_BASE_URL": server.url,
                            "OWC_INSTALL_DIR": str(bin_dir),
                            "XDG_DATA_HOME": str(self.home / "share"),
                            "OWC_OS": platform,
                            "OWC_ARCH": arch,
                            "PATH": f"{bin_dir}:{os.environ['PATH']}",
                        }
                    )
                self.assertEqual(res.returncode, 0, res.stderr)
                self.assertFalse(owc_path.is_symlink())
                self.assertTrue(owc_path.is_file())
                out = subprocess.run([str(owc_path), "--version"], capture_output=True, text=True, check=True)
                self.assertEqual(out.stdout.strip(), "owc 0.1.20")

        home = tempfile.TemporaryDirectory()
        self.addCleanup(home.cleanup)
        self.home = Path(home.name)
        log, running = self.home / "calls", self.home / "running"
        default_dir = self.home / ".local" / "lib" / "open-web-corpus"
        place_owc(default_dir / "owc", fake_owc("0.1.19", log, running))
        place_owc(default_dir / "owc-desktop", b"#!/bin/sh\nexit 0\n")
        bin_dir = self.home / ".local" / "bin"
        files = release("owc-x86_64-unknown-linux-gnu.tar.gz", make_archive(fake_owc("0.1.20", log, running)))
        with StaticServer(files) as server:
            res = self.run_headless(
                {
                    "OWC_BASE_URL": server.url,
                    "OWC_INSTALL_DIR": str(bin_dir),
                    "OWC_OS": "Linux",
                    "OWC_ARCH": "x86_64",
                }
            )
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("desktop app is already installed", res.stderr)
        self.assertFalse((bin_dir / "owc").exists())

    def test_desktop_protects_unrelated_owc_and_warns(self):
        for platform in ("Linux", "Darwin"):
            with self.subTest(platform=platform):
                home = tempfile.TemporaryDirectory()
                self.addCleanup(home.cleanup)
                self.home = Path(home.name)
                log, running = self.home / "calls", self.home / "running"
                bin_dir = self.home / ("bin" if platform == "Linux" else ".local/bin")
                owc_path = bin_dir / "owc"
                place_owc(owc_path, b"#!/bin/sh\necho 'unrelated-tool 1.0'\n")

                if platform == "Linux":
                    res, desktop_dir = self.install_linux(
                        fake_owc("0.1.20", log, running),
                        env_extra={"PATH": "/usr/bin:/bin"},
                    )
                    bundled = desktop_dir / "owc"
                else:
                    res, bundled = self.install_macos(
                        fake_owc("0.1.20", log, running),
                        env_extra={"PATH": "/usr/bin:/bin"},
                    )
                self.assertEqual(res.returncode, 0, res.stderr)
                self.assertTrue(bundled.is_file())
                self.assertIn("not Open Web Corpus", res.stderr)
                self.assertFalse(owc_path.is_symlink())
                out = subprocess.run([str(owc_path), "--version"], capture_output=True, text=True, check=True)
                self.assertEqual(out.stdout.strip(), "unrelated-tool 1.0")
                self.assertNotIn("To use owc, open a new terminal", res.stdout)

                owc_path.unlink()
                os.symlink("/nonexistent/other-owc", owc_path)
                if platform == "Linux":
                    res, _ = self.install_linux(fake_owc("0.1.20", log, running))
                else:
                    res, _ = self.install_macos(fake_owc("0.1.20", log, running))
                self.assertEqual(res.returncode, 0, res.stderr)
                self.assertIn("not Open Web Corpus", res.stderr)
                self.assertEqual(os.readlink(owc_path), "/nonexistent/other-owc")

    def test_desktop_uninstall_removes_app_and_links_without_touching_unrelated_owc(self):
        for platform in ("Linux", "Darwin"):
            with self.subTest(platform=platform):
                home = tempfile.TemporaryDirectory()
                self.addCleanup(home.cleanup)
                self.home = Path(home.name)
                log, running = self.home / "calls", self.home / "running"
                bin_dir = self.home / ("bin" if platform == "Linux" else ".local/bin")
                if platform == "Linux":
                    res, desktop_root = self.install_linux(fake_owc("0.1.20", log, running))
                    uninstall_env = {
                        "OWC_DESKTOP_DIR": str(desktop_root),
                        "OWC_INSTALL_DIR": str(bin_dir),
                        "XDG_DATA_HOME": str(self.home / "share"),
                        "OWC_OS": "Linux",
                    }
                else:
                    res, bundled = self.install_macos(fake_owc("0.1.20", log, running))
                    desktop_root = bundled.parents[2]
                    uninstall_env = {
                        "OWC_APP_DIR": str(self.home / "Applications"),
                        "OWC_INSTALL_DIR": str(bin_dir),
                        "OWC_OS": "Darwin",
                    }
                self.assertEqual(res.returncode, 0, res.stderr)
                owc_link = bin_dir / "owc"
                self.assertTrue(owc_link.is_symlink())

                removed = self.run_installer(uninstall_env, ["--uninstall"])
                self.assertEqual(removed.returncode, 0, removed.stderr)
                self.assertFalse(desktop_root.exists())
                self.assertFalse(owc_link.exists())
                self.assertFalse(owc_link.is_symlink())
                if platform == "Linux":
                    self.assertFalse((bin_dir / "open-web-corpus").exists())
                    self.assertFalse((bin_dir / "open-web-corpus").is_symlink())
                    self.assertFalse((self.home / "share" / "applications" / "open-web-corpus.desktop").exists())

                if platform == "Linux":
                    self.install_linux(fake_owc("0.1.20", log, running))
                else:
                    self.install_macos(fake_owc("0.1.20", log, running))
                shutil.rmtree(desktop_root)
                self.assertTrue(owc_link.is_symlink())
                self.assertFalse(owc_link.exists())
                cleaned = self.run_installer(uninstall_env, ["--uninstall"])
                self.assertEqual(cleaned.returncode, 0, cleaned.stderr)
                self.assertFalse(owc_link.is_symlink())

                place_owc(owc_link, b"#!/bin/sh\necho 'unrelated-tool 1.0'\n")
                if platform == "Linux":
                    self.install_linux(fake_owc("0.1.20", log, running))
                else:
                    self.install_macos(fake_owc("0.1.20", log, running))
                removed = self.run_installer(uninstall_env, ["--uninstall"])
                self.assertEqual(removed.returncode, 0, removed.stderr)
                self.assertFalse(desktop_root.exists())
                self.assertTrue(owc_link.is_file())
                self.assertFalse(owc_link.is_symlink())

    def test_desktop_update_repairs_broken_link_and_cleans_up_moved_installation(self):
        log, running = self.home / "calls", self.home / "running"
        bin_dir = self.home / "bin"
        dir_a = self.home / "lib-a" / "open-web-corpus"
        dir_b = self.home / "lib-b" / "open-web-corpus"

        res, _ = self.install_linux(
            fake_owc("0.1.19", log, running),
            env_extra={"OWC_DESKTOP_DIR": str(dir_a), "PATH": f"{bin_dir}:{os.environ['PATH']}"},
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual((bin_dir / "owc").resolve(), (dir_a / "owc").resolve())

        res, _ = self.install_linux(
            fake_owc("0.1.20", log, running),
            env_extra={"OWC_DESKTOP_DIR": str(dir_b), "PATH": f"{bin_dir}:{os.environ['PATH']}"},
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual((bin_dir / "owc").resolve(), (dir_b / "owc").resolve())
        self.assertFalse(dir_a.exists())

        shutil.rmtree(dir_b)
        self.assertTrue((bin_dir / "owc").is_symlink())
        self.assertFalse((bin_dir / "owc").exists())
        res, _ = self.install_linux(
            fake_owc("0.1.20", log, running),
            env_extra={"OWC_DESKTOP_DIR": str(dir_b), "PATH": f"{bin_dir}:{os.environ['PATH']}"},
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual((bin_dir / "owc").resolve(), (dir_b / "owc").resolve())
        out = subprocess.run([str(bin_dir / "owc"), "--version"], capture_output=True, text=True, check=True)
        self.assertEqual(out.stdout.strip(), "owc 0.1.20")

        shutil.rmtree(dir_b)
        files = release("owc-x86_64-unknown-linux-gnu.tar.gz", make_archive(fake_owc("0.1.21", log, running)))
        with StaticServer(files) as server:
            res = self.run_headless(
                {
                    "OWC_BASE_URL": server.url,
                    "OWC_INSTALL_DIR": str(bin_dir),
                    "XDG_DATA_HOME": str(self.home / "share"),
                    "OWC_OS": "Linux",
                    "OWC_ARCH": "x86_64",
                    "PATH": f"{bin_dir}:{os.environ['PATH']}",
                }
            )
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertFalse((bin_dir / "owc").is_symlink())
        out = subprocess.run([str(bin_dir / "owc"), "--version"], capture_output=True, text=True, check=True)
        self.assertEqual(out.stdout.strip(), "owc 0.1.21")

    def test_unrelated_open_web_corpus_directory_and_custom_folder_files_are_untouched(self):
        log, running = self.home / "calls", self.home / "running"
        bin_dir = self.home / "bin"
        src_dir = self.home / "src" / "open-web-corpus"
        src_dir.mkdir(parents=True)
        unrelated_owc = (
            b'#!/bin/sh\n'
            b'case "$1" in\n'
            b'  --version) echo "owc 1.2.3" ;;\n'
            b'  --help) echo "Usage: custom owc" ;;\n'
            b'esac\n'
        )
        place_owc(src_dir / "owc", unrelated_owc)
        src_license = src_dir / "LICENSE"
        src_license.write_text("my project license", encoding="utf-8")
        bin_dir.mkdir(parents=True, exist_ok=True)
        os.symlink(src_dir / "owc", bin_dir / "owc")

        res, _ = self.install_linux(
            fake_owc("0.1.20", log, running),
            env_extra={"PATH": f"{bin_dir}:{os.environ['PATH']}"},
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertIn("not Open Web Corpus", res.stderr)
        self.assertEqual(os.readlink(bin_dir / "owc"), str(src_dir / "owc"))
        self.assertEqual((src_dir / "owc").read_bytes(), unrelated_owc)
        self.assertEqual(src_license.read_text(encoding="utf-8"), "my project license")

        res = self.run_installer(
            {
                "OWC_DESKTOP_DIR": str(src_dir),
                "OWC_INSTALL_DIR": str(bin_dir),
                "XDG_DATA_HOME": str(self.home / "share"),
                "OWC_OS": "Linux",
            },
            ["--uninstall"],
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual(os.readlink(bin_dir / "owc"), str(src_dir / "owc"))
        self.assertEqual((src_dir / "owc").read_bytes(), unrelated_owc)
        self.assertEqual(src_license.read_text(encoding="utf-8"), "my project license")

        files = release("owc-x86_64-unknown-linux-gnu.tar.gz", make_archive(fake_owc("0.1.20", log, running)))
        with StaticServer(files) as server:
            res = self.run_headless(
                {
                    "OWC_BASE_URL": server.url,
                    "OWC_INSTALL_DIR": str(bin_dir),
                    "XDG_DATA_HOME": str(self.home / "share"),
                    "OWC_OS": "Linux",
                    "OWC_ARCH": "x86_64",
                }
            )
        self.assertNotEqual(res.returncode, 0)
        self.assertEqual(os.readlink(bin_dir / "owc"), str(src_dir / "owc"))
        self.assertEqual((src_dir / "owc").read_bytes(), unrelated_owc)
        self.assertEqual(src_license.read_text(encoding="utf-8"), "my project license")

        res = self.run_headless(
            {
                "OWC_INSTALL_DIR": str(bin_dir),
                "XDG_DATA_HOME": str(self.home / "share"),
                "OWC_OS": "Linux",
            },
            ["--uninstall"],
        )
        self.assertNotEqual(res.returncode, 0)
        self.assertEqual(os.readlink(bin_dir / "owc"), str(src_dir / "owc"))
        self.assertEqual((src_dir / "owc").read_bytes(), unrelated_owc)
        self.assertEqual(src_license.read_text(encoding="utf-8"), "my project license")

    def test_protects_unrelated_owc_that_prints_semver_without_owc_help(self):
        fake_other = (
            b'#!/bin/sh\n'
            b'case "$1" in\n'
            b'  --version) echo "owc 1.2.3" ;;\n'
            b'  --help) echo "Usage: owc [files]" ;;\n'
            b'esac\n'
        )
        for platform in ("Linux", "Darwin"):
            with self.subTest(platform=platform):
                home = tempfile.TemporaryDirectory()
                self.addCleanup(home.cleanup)
                self.home = Path(home.name)
                log, running = self.home / "calls", self.home / "running"
                bin_dir = self.home / ("bin" if platform == "Linux" else ".local/bin")
                owc_path = bin_dir / "owc"
                place_owc(owc_path, fake_other)

                if platform == "Linux":
                    res, _ = self.install_linux(fake_owc("0.1.20", log, running))
                else:
                    res, _ = self.install_macos(fake_owc("0.1.20", log, running))
                self.assertEqual(res.returncode, 0, res.stderr)
                self.assertIn("not Open Web Corpus", res.stderr)
                self.assertFalse(owc_path.is_symlink())
                self.assertEqual(owc_path.read_bytes(), fake_other)

                uninstall_env = (
                    {"OWC_INSTALL_DIR": str(bin_dir), "XDG_DATA_HOME": str(self.home / "share"), "OWC_OS": "Linux"}
                    if platform == "Linux"
                    else {"OWC_APP_DIR": str(self.home / "Applications"), "OWC_INSTALL_DIR": str(bin_dir), "OWC_OS": "Darwin"}
                )
                self.assertEqual(self.run_installer(uninstall_env, ["--uninstall"]).returncode, 0)

                target = "x86_64-unknown-linux-gnu" if platform == "Linux" else "aarch64-apple-darwin"
                arch = "x86_64" if platform == "Linux" else "arm64"
                files = release(f"owc-{target}.tar.gz", make_archive(fake_owc("0.1.20", log, running)))
                with StaticServer(files) as server:
                    res = self.run_headless(
                        {
                            "OWC_BASE_URL": server.url,
                            "OWC_INSTALL_DIR": str(bin_dir),
                            "XDG_DATA_HOME": str(self.home / "share"),
                            "OWC_OS": platform,
                            "OWC_ARCH": arch,
                        }
                    )
                self.assertNotEqual(res.returncode, 0)
                self.assertIn("not Open Web Corpus", res.stderr)
                self.assertEqual(owc_path.read_bytes(), fake_other)

                res = self.run_headless(
                    {"OWC_INSTALL_DIR": str(bin_dir), "XDG_DATA_HOME": str(self.home / "share"), "OWC_OS": platform},
                    ["--uninstall"],
                )
                self.assertNotEqual(res.returncode, 0)
                self.assertIn("not Open Web Corpus", res.stderr)
                self.assertEqual(owc_path.read_bytes(), fake_other)

    def test_running_desktop_via_symlink_name_and_missing_pgrep_blocks_uninstall_and_warns_on_upgrade(self):
        log, running = self.home / "calls", self.home / "running"
        bin_dir = self.home / "bin"
        res, desktop_dir = self.install_linux(
            fake_owc("0.1.19", log, running),
            env_extra={"PATH": f"{bin_dir}:{os.environ['PATH']}"},
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        running.touch()

        for label, open_env in [
            ("pgrep-symlink", self.app_open("open-web-corpus")),
            ("ps-fallback-symlink", self.app_open_without_pgrep("open-web-corpus")),
        ]:
            with self.subTest(mode=label):
                res = self.run_installer(
                    {
                        "OWC_DESKTOP_DIR": str(desktop_dir),
                        "OWC_INSTALL_DIR": str(bin_dir),
                        "XDG_DATA_HOME": str(self.home / "share"),
                        "OWC_OS": "Linux",
                        **open_env,
                    },
                    ["--uninstall"],
                )
                self.assertNotEqual(res.returncode, 0)
                self.assertIn("Open Web Corpus is open", res.stderr)
                self.assertTrue((desktop_dir / "owc-desktop").is_file())
                self.assertTrue((bin_dir / "owc").is_symlink())
                self.assertTrue(running.exists())

                res, _ = self.install_linux(
                    fake_owc("0.1.20", log, running),
                    env_extra={"OWC_DESKTOP_DIR": str(desktop_dir), **open_env},
                )
                self.assertEqual(res.returncode, 0, res.stderr)
                self.assertIn("Open Web Corpus is open. Quit it and open it again to use the new version.", res.stdout)

    def test_uninstall_stops_running_peer_and_refuses_if_peer_will_not_stop(self):
        for platform in ("Linux", "Darwin"):
            with self.subTest(kind="desktop", platform=platform):
                home = tempfile.TemporaryDirectory()
                self.addCleanup(home.cleanup)
                self.home = Path(home.name)
                log, running = self.home / "calls", self.home / "running"
                bin_dir = self.home / ("bin" if platform == "Linux" else ".local/bin")
                if platform == "Linux":
                    res, desktop_root = self.install_linux(fake_owc("0.1.20", log, running))
                    uninstall_env = {
                        "OWC_DESKTOP_DIR": str(desktop_root),
                        "OWC_INSTALL_DIR": str(bin_dir),
                        "XDG_DATA_HOME": str(self.home / "share"),
                        "OWC_OS": "Linux",
                    }
                else:
                    res, bundled = self.install_macos(fake_owc("0.1.20", log, running))
                    desktop_root = bundled.parents[2]
                    uninstall_env = {
                        "OWC_APP_DIR": str(self.home / "Applications"),
                        "OWC_INSTALL_DIR": str(bin_dir),
                        "OWC_OS": "Darwin",
                    }
                self.assertEqual(res.returncode, 0, res.stderr)
                running.touch()
                removed = self.run_installer(uninstall_env, ["--uninstall"])
                self.assertEqual(removed.returncode, 0, removed.stderr)
                self.assertIn("Stopped the running peer.", removed.stdout)
                self.assertFalse(running.exists())
                self.assertFalse(desktop_root.exists())
                self.assertFalse((bin_dir / "owc").is_symlink())

                stuck = (
                    b'#!/bin/sh\n'
                    b'case "$*" in\n'
                    b'  --version) echo "owc 0.1.20" ;;\n'
                    b'  --help) echo "Open Web Corpus" ;;\n'
                    b'  "peer stop") echo "owc: peer control socket is unresponsive" >&2; exit 1 ;;\n'
                    b'esac\n'
                )
                if platform == "Linux":
                    place_owc(desktop_root / "owc", stuck)
                    place_owc(desktop_root / "owc-desktop", b"#!/bin/sh\nexit 0\n")
                    (desktop_root / ".owc-desktop-install").write_text("open-web-corpus-desktop\n", encoding="utf-8")
                    os.symlink(desktop_root / "owc", bin_dir / "owc")
                else:
                    place_owc(desktop_root / "Contents" / "MacOS" / "owc", stuck)
                    place_owc(desktop_root / "Contents" / "MacOS" / "owc-desktop", b"#!/bin/sh\nexit 0\n")
                    os.symlink(desktop_root / "Contents" / "MacOS" / "owc", bin_dir / "owc")
                running.touch()
                blocked = self.run_installer(uninstall_env, ["--uninstall"])
                self.assertNotEqual(blocked.returncode, 0)
                self.assertIn("nothing was removed", blocked.stderr)
                self.assertTrue(desktop_root.exists())
                self.assertTrue((bin_dir / "owc").is_symlink())

        home = tempfile.TemporaryDirectory()
        self.addCleanup(home.cleanup)
        self.home = Path(home.name)
        log, running = self.home / "calls", self.home / "running"
        bin_dir = self.home / ".local" / "bin"
        place_owc(bin_dir / "owc", fake_owc("0.1.20", log, running))
        running.touch()
        removed = self.run_headless({"OWC_INSTALL_DIR": str(bin_dir), "OWC_OS": "Linux"}, ["--uninstall"])
        self.assertEqual(removed.returncode, 0, removed.stderr)
        self.assertIn("Stopped the running peer.", removed.stdout)
        self.assertFalse(running.exists())
        self.assertFalse((bin_dir / "owc").exists())

        stuck = (
            b'#!/bin/sh\n'
            b'case "$*" in\n'
            b'  --version) echo "owc 0.1.20" ;;\n'
            b'  --help) echo "Open Web Corpus" ;;\n'
            b'  "peer stop") echo "owc: peer control socket is unresponsive" >&2; exit 1 ;;\n'
            b'esac\n'
        )
        place_owc(bin_dir / "owc", stuck)
        blocked = self.run_headless({"OWC_INSTALL_DIR": str(bin_dir), "OWC_OS": "Linux"}, ["--uninstall"])
        self.assertNotEqual(blocked.returncode, 0)
        self.assertIn("nothing was removed", blocked.stderr)
        self.assertTrue((bin_dir / "owc").is_file())

    def test_headless_refuses_when_unlinked_macos_system_or_user_app_bundle_exists(self):
        for app_parent_name in ("SystemApplications", "Applications"):
            with self.subTest(location=app_parent_name):
                home = tempfile.TemporaryDirectory()
                self.addCleanup(home.cleanup)
                self.home = Path(home.name)
                log, running = self.home / "calls", self.home / "running"
                parent = self.home / app_parent_name
                bundle = parent / "Open Web Corpus.app"
                place_owc(bundle / "Contents" / "MacOS" / "owc", fake_owc("0.1.19", log, running))
                place_owc(bundle / "Contents" / "MacOS" / "owc-desktop", b"#!/bin/sh\nexit 0\n")
                (bundle / "Contents" / "Info.plist").write_text("<plist/>", encoding="utf-8")
                bin_dir = self.home / ".local" / "bin"

                files = release("owc-aarch64-apple-darwin.tar.gz", make_archive(fake_owc("0.1.20", log, running)))
                with StaticServer(files) as server:
                    res = self.run_headless(
                        {
                            "OWC_BASE_URL": server.url,
                            "OWC_INSTALL_DIR": str(bin_dir),
                            "OWC_SYSTEM_APP_DIR": str(self.home / "SystemApplications"),
                            "OWC_OS": "Darwin",
                            "OWC_ARCH": "arm64",
                            "PATH": f"{bin_dir}:{os.environ['PATH']}",
                        }
                    )
                self.assertNotEqual(res.returncode, 0)
                self.assertIn("desktop app is already installed", res.stderr)
                self.assertTrue(bundle.exists())
                self.assertFalse((bin_dir / "owc").exists())

                uninstalled = self.run_installer(
                    {
                        "OWC_INSTALL_DIR": str(bin_dir),
                        "OWC_SYSTEM_APP_DIR": str(self.home / "SystemApplications"),
                        "OWC_OS": "Darwin",
                    },
                    ["--uninstall"],
                )
                self.assertEqual(uninstalled.returncode, 0, uninstalled.stderr)
                self.assertFalse(bundle.exists())

                with StaticServer(files) as server:
                    res = self.run_headless(
                        {
                            "OWC_BASE_URL": server.url,
                            "OWC_INSTALL_DIR": str(bin_dir),
                            "OWC_SYSTEM_APP_DIR": str(self.home / "SystemApplications"),
                            "OWC_OS": "Darwin",
                            "OWC_ARCH": "arm64",
                            "PATH": f"{bin_dir}:{os.environ['PATH']}",
                        }
                    )
                self.assertEqual(res.returncode, 0, res.stderr)
                self.assertTrue((bin_dir / "owc").is_file())

    def test_linux_uninstall_custom_desktop_dir_without_override_cleans_links_even_when_owc_desktop_is_missing(self):
        log, running = self.home / "calls", self.home / "running"
        bin_dir = self.home / "bin"
        custom_dir = self.home / "my-custom-app"
        res, _ = self.install_linux(
            fake_owc("0.1.20", log, running),
            env_extra={"OWC_DESKTOP_DIR": str(custom_dir), "PATH": f"{bin_dir}:{os.environ['PATH']}"},
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual((bin_dir / "owc").resolve(), (custom_dir / "owc").resolve())

        (custom_dir / "owc-desktop").unlink()
        removed = self.run_installer(
            {
                "OWC_INSTALL_DIR": str(bin_dir),
                "XDG_DATA_HOME": str(self.home / "share"),
                "OWC_OS": "Linux",
            },
            ["--uninstall"],
        )
        self.assertEqual(removed.returncode, 0, removed.stderr)
        self.assertFalse(custom_dir.exists())
        self.assertFalse((bin_dir / "owc").exists())
        self.assertFalse((bin_dir / "owc").is_symlink())
        self.assertFalse((bin_dir / "open-web-corpus").exists())
        self.assertFalse((bin_dir / "open-web-corpus").is_symlink())

    def test_headless_with_no_path_still_refuses_when_desktop_is_installed(self):
        log, running = self.home / "calls", self.home / "running"
        bin_dir = self.home / "bin"
        res, desktop_dir = self.install_linux(
            fake_owc("0.1.19", log, running),
            env_extra={"PATH": f"{bin_dir}:{os.environ['PATH']}"},
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        owc_link = bin_dir / "owc"
        self.assertTrue(owc_link.is_symlink())

        files = release("owc-x86_64-unknown-linux-gnu.tar.gz", make_archive(fake_owc("0.1.20", log, running)))
        with StaticServer(files) as server:
            res = self.run_headless(
                {
                    "OWC_BASE_URL": server.url,
                    "OWC_INSTALL_DIR": str(bin_dir),
                    "XDG_DATA_HOME": str(self.home / "share"),
                    "OWC_NO_PATH": "1",
                    "OWC_OS": "Linux",
                    "OWC_ARCH": "x86_64",
                    "PATH": f"{bin_dir}:{os.environ['PATH']}",
                }
            )
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("desktop app is already installed", res.stderr)
        self.assertTrue(owc_link.is_symlink())
        self.assertEqual(owc_link.resolve(), (desktop_dir / "owc").resolve())

    def test_linux_uninstall_marked_custom_dir_without_record_stops_peer_and_removes_binaries_and_links(self):
        log, running = self.home / "calls", self.home / "running"
        bin_dir = self.home / "bin"
        custom_dir = self.home / "marked-custom-app"
        res, _ = self.install_linux(
            fake_owc("0.1.20", log, running),
            env_extra={"OWC_DESKTOP_DIR": str(custom_dir), "PATH": f"{bin_dir}:{os.environ['PATH']}"},
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        record = self.home / "share" / "open-web-corpus" / "desktop-install-path"
        self.assertTrue(record.is_file())
        record.unlink()
        self.assertTrue((custom_dir / ".owc-desktop-install").is_file())
        running.touch()

        removed = self.run_installer(
            {
                "OWC_INSTALL_DIR": str(bin_dir),
                "XDG_DATA_HOME": str(self.home / "share"),
                "OWC_OS": "Linux",
            },
            ["--uninstall"],
        )
        self.assertEqual(removed.returncode, 0, removed.stderr)
        self.assertIn("Stopped the running peer.", removed.stdout)
        self.assertFalse(running.exists())
        self.assertFalse((custom_dir / "owc").exists())
        self.assertFalse((custom_dir / "owc-desktop").exists())
        self.assertFalse(custom_dir.exists())
        self.assertFalse((bin_dir / "owc").is_symlink())
        self.assertFalse((bin_dir / "open-web-corpus").is_symlink())

    def test_linux_uninstall_with_trailing_slash_and_symlinked_parent_removes_all_links(self):
        log, running = self.home / "calls", self.home / "running"
        bin_dir = self.home / "bin"
        custom_dir = self.home / "trailing-app"
        res, _ = self.install_linux(
            fake_owc("0.1.20", log, running),
            env_extra={"OWC_DESKTOP_DIR": str(custom_dir), "PATH": f"{bin_dir}:{os.environ['PATH']}"},
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        removed = self.run_installer(
            {
                "OWC_DESKTOP_DIR": f"{custom_dir}/",
                "OWC_INSTALL_DIR": str(bin_dir),
                "XDG_DATA_HOME": str(self.home / "share"),
                "OWC_OS": "Linux",
            },
            ["--uninstall"],
        )
        self.assertEqual(removed.returncode, 0, removed.stderr)
        self.assertFalse(custom_dir.exists())
        self.assertFalse((bin_dir / "owc").is_symlink())
        self.assertFalse((bin_dir / "open-web-corpus").is_symlink())

        real_parent = self.home / "real-parent"
        real_parent.mkdir()
        link_parent = self.home / "link-parent"
        os.symlink(real_parent, link_parent)
        real_dir = real_parent / "app"
        link_dir = link_parent / "app"
        res, _ = self.install_linux(
            fake_owc("0.1.20", log, running),
            env_extra={"OWC_DESKTOP_DIR": str(real_dir), "PATH": f"{bin_dir}:{os.environ['PATH']}"},
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        removed = self.run_installer(
            {
                "OWC_DESKTOP_DIR": f"{link_dir}/",
                "OWC_INSTALL_DIR": str(bin_dir),
                "XDG_DATA_HOME": str(self.home / "share"),
                "OWC_OS": "Linux",
            },
            ["--uninstall"],
        )
        self.assertEqual(removed.returncode, 0, removed.stderr)
        self.assertFalse(real_dir.exists())
        self.assertFalse((bin_dir / "owc").is_symlink())
        self.assertFalse((bin_dir / "open-web-corpus").is_symlink())

    def test_uninstall_removes_boot_services_on_linux_and_macos(self):
        for kind in ("headless", "desktop"):
            for platform in ("Linux", "Darwin"):
                with self.subTest(kind=kind, platform=platform):
                    home = tempfile.TemporaryDirectory()
                    self.addCleanup(home.cleanup)
                    self.home = Path(home.name)
                    log, running = self.home / "calls", self.home / "running"
                    svc_log = self.home / "svc.log"
                    fake_tools = self.home / "fake-tools"
                    fake_tools.mkdir()
                    place_owc(
                        fake_tools / "systemctl",
                        f'#!/bin/sh\necho "systemctl $*" >> "{svc_log}"\nexit 0\n'.encode(),
                    )
                    place_owc(
                        fake_tools / "launchctl",
                        f'#!/bin/sh\necho "launchctl $*" >> "{svc_log}"\nexit 0\n'.encode(),
                    )
                    path_env = f"{fake_tools}:{os.environ['PATH']}"
                    bin_dir = self.home / ".local" / "bin"

                    if platform == "Linux":
                        unit_dir = self.home / ".config" / "systemd" / "user"
                        wants_dir = unit_dir / "default.target.wants"
                        wants_dir.mkdir(parents=True)
                        service_file = unit_dir / "owc.service"
                        service_file.write_text("[Unit]\nDescription=Open Web Corpus peer\n", encoding="utf-8")
                        wants_link = wants_dir / "owc.service"
                        os.symlink(service_file, wants_link)
                    else:
                        agents_dir = self.home / "Library" / "LaunchAgents"
                        agents_dir.mkdir(parents=True)
                        service_file = agents_dir / "org.openwebcorpus.owc.plist"
                        service_file.write_text("<plist/>", encoding="utf-8")
                        wants_link = None

                    if kind == "headless":
                        place_owc(bin_dir / "owc", fake_owc("0.1.20", log, running))
                        running.touch()
                        res = self.run_headless(
                            {"OWC_INSTALL_DIR": str(bin_dir), "OWC_OS": platform, "PATH": path_env},
                            ["--uninstall"],
                        )
                    elif platform == "Linux":
                        install_res, desktop_root = self.install_linux(
                            fake_owc("0.1.20", log, running),
                            env_extra={"OWC_INSTALL_DIR": str(bin_dir), "PATH": path_env},
                        )
                        self.assertEqual(install_res.returncode, 0, install_res.stderr)
                        running.touch()
                        res = self.run_installer(
                            {
                                "OWC_DESKTOP_DIR": str(desktop_root),
                                "OWC_INSTALL_DIR": str(bin_dir),
                                "XDG_DATA_HOME": str(self.home / "share"),
                                "OWC_OS": "Linux",
                                "PATH": path_env,
                            },
                            ["--uninstall"],
                        )
                    else:
                        install_res, _ = self.install_macos(
                            fake_owc("0.1.20", log, running),
                            env_extra={"OWC_INSTALL_DIR": str(bin_dir), "PATH": path_env},
                        )
                        self.assertEqual(install_res.returncode, 0, install_res.stderr)
                        running.touch()
                        res = self.run_installer(
                            {
                                "OWC_APP_DIR": str(self.home / "Applications"),
                                "OWC_INSTALL_DIR": str(bin_dir),
                                "OWC_OS": "Darwin",
                                "PATH": path_env,
                            },
                            ["--uninstall"],
                        )

                    self.assertEqual(res.returncode, 0, res.stderr)
                    self.assertFalse(running.exists())
                    self.assertFalse(service_file.exists())
                    if wants_link is not None:
                        self.assertFalse(wants_link.exists())
                        self.assertFalse(wants_link.is_symlink())
                    svc_calls = svc_log.read_text(encoding="utf-8")
                    if platform == "Linux":
                        self.assertIn("systemctl --user disable --now owc.service", svc_calls)
                        self.assertIn("systemctl --user daemon-reload", svc_calls)
                    else:
                        self.assertIn("launchctl disable gui/", svc_calls)
                        self.assertIn("launchctl bootout gui/", svc_calls)

    def test_desktop_uninstall_leaves_headless_service_alone_and_preserves_service_when_stop_fails(self):
        home = tempfile.TemporaryDirectory()
        self.addCleanup(home.cleanup)
        self.home = Path(home.name)
        log, running = self.home / "calls", self.home / "running"
        svc_log = self.home / "svc.log"
        fake_tools = self.home / "fake-tools"
        fake_tools.mkdir()
        place_owc(
            fake_tools / "systemctl",
            f'#!/bin/sh\necho "systemctl $*" >> "{svc_log}"\nexit 0\n'.encode(),
        )
        path_env = f"{fake_tools}:{os.environ['PATH']}"
        bin_dir = self.home / ".local" / "bin"
        unit_file = self.home / ".config" / "systemd" / "user" / "owc.service"
        unit_file.parent.mkdir(parents=True)
        unit_file.write_text("[Unit]\nDescription=Open Web Corpus peer\n", encoding="utf-8")

        place_owc(bin_dir / "owc", fake_owc("0.1.20", log, running))
        res = self.run_installer(
            {"OWC_INSTALL_DIR": str(bin_dir), "OWC_OS": "Linux", "PATH": path_env},
            ["--uninstall"],
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertIn("Open Web Corpus is not installed.", res.stdout)
        self.assertTrue(unit_file.is_file())
        self.assertFalse(svc_log.exists())

        stuck = (
            b'#!/bin/sh\n'
            b'case "$*" in\n'
            b'  --version) echo "owc 0.1.20" ;;\n'
            b'  --help) echo "Open Web Corpus" ;;\n'
            b'  "peer stop") echo "owc: peer control socket is unresponsive" >&2; exit 1 ;;\n'
            b'esac\n'
        )
        place_owc(bin_dir / "owc", stuck)
        blocked = self.run_headless(
            {"OWC_INSTALL_DIR": str(bin_dir), "OWC_OS": "Linux", "PATH": path_env},
            ["--uninstall"],
        )
        self.assertNotEqual(blocked.returncode, 0)
        self.assertTrue(unit_file.is_file())
        self.assertFalse(svc_log.exists())


if __name__ == "__main__":
    unittest.main()
