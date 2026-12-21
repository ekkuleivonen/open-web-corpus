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
    def test_repo_manifests_agree(self):
        version = check_versions(ROOT)
        self.assertTrue(version)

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

    def run_installer(self, env_extra: dict[str, str]) -> subprocess.CompletedProcess[str]:
        env = os.environ.copy()
        env.pop("ZDOTDIR", None)
        env.pop("XDG_CONFIG_HOME", None)
        env.update({"HOME": str(self.home), "SHELL": "/bin/bash"})
        env.update(env_extra)
        return subprocess.run(
            ["sh", str(HEADLESS_INSTALL_SH)],
            env=env,
            capture_output=True,
            text=True,
        )

    def test_installs_verified_binary_for_latest(self):
        archive = make_archive(b"#!/bin/sh\necho 'owc 0.1.0'\n")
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
            binary = install_dir / "owc"
            self.assertTrue(binary.is_file())
            out = subprocess.run([str(binary), "--version"], capture_output=True, text=True, check=True)
            self.assertEqual(out.stdout.strip(), "owc 0.1.0")

    def test_installs_the_browser_after_owc(self):
        archive = make_archive(b'#!/bin/sh\necho "$*" >> "$(dirname "$0")/calls"\necho \'owc 0.1.0\'\n')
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
            calls = (install_dir / "calls").read_text().splitlines()
            self.assertEqual(calls[-1], "browser install")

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

    def test_rejects_corrupted_archive_without_installing(self):
        archive = make_archive(b"#!/bin/sh\necho 'owc 0.1.0'\n")
        bad_sums = b"0" * 64 + b"  owc-x86_64-unknown-linux-gnu.tar.gz\n"
        files = {
            "/latest/download/owc-x86_64-unknown-linux-gnu.tar.gz": archive,
            "/latest/download/SHA256SUMS.txt": bad_sums,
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
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("checksum mismatch", result.stderr)
            self.assertFalse((install_dir / "owc").exists())

    def test_rejects_unrunnable_binary_without_replacing_existing(self):
        archive = make_archive(b"#!/bin/sh\nexit 23\n")
        digest = hashlib.sha256(archive).hexdigest()
        sums = f"{digest}  owc-x86_64-unknown-linux-gnu.tar.gz\n".encode("utf-8")
        files = {
            "/latest/download/owc-x86_64-unknown-linux-gnu.tar.gz": archive,
            "/latest/download/SHA256SUMS.txt": sums,
        }
        with StaticServer(files) as server, tempfile.TemporaryDirectory() as tmp:
            install_dir = Path(tmp) / "bin"
            install_dir.mkdir(parents=True)
            existing = install_dir / "owc"
            existing.write_bytes(b"#!/bin/sh\necho 'owc 0.0.9'\n")
            existing.chmod(0o755)
            result = self.run_installer(
                {
                    "OWC_BASE_URL": server.url,
                    "OWC_INSTALL_DIR": str(install_dir),
                    "OWC_OS": "Linux",
                    "OWC_ARCH": "x86_64",
                }
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("could not run", result.stderr)
            out = subprocess.run([str(existing), "--version"], capture_output=True, text=True, check=True)
            self.assertEqual(out.stdout.strip(), "owc 0.0.9")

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
        archive = make_archive(b"#!/bin/sh\necho 'owc 0.1.0'\n")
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
                    archive = make_archive(b"#!/bin/sh\necho 'owc 0.1.0'\n")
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

    def test_site_install_commands_match_scripts_and_release_workflow(self):
        import re

        index_html = (ROOT / "site" / "public" / "index.html").read_text(encoding="utf-8")
        workflow = (ROOT / ".github" / "workflows" / "release.yml").read_text(encoding="utf-8")
        self.assertIn("https://openwebcorpus.org/desktop-install.sh", index_html)
        self.assertIn("https://openwebcorpus.org/headless-install.sh", index_html)
        self.assertNotIn("https://openwebcorpus.org/install.sh", index_html)
        self.assertFalse(re.findall(r"\.(?:dmg|AppImage|deb)\b", index_html))
        self.assertFalse(re.findall(r"\.(?:dmg|AppImage|deb)\b", workflow))
        self.assertTrue(DESKTOP_INSTALL_SH.is_file())
        self.assertTrue(HEADLESS_INSTALL_SH.is_file())
        self.assertFalse((ROOT / "site" / "public" / "install.sh").exists())
        self.assertIn("owc-${{ matrix.target }}.tar.gz", workflow)
        self.assertIn("open-web-corpus-desktop-${{ matrix.target }}.tar.gz", workflow)


class DesktopInstallScriptTest(unittest.TestCase):
    def setUp(self):
        home = tempfile.TemporaryDirectory()
        self.addCleanup(home.cleanup)
        self.home = Path(home.name)

    def run_installer(self, env_extra: dict[str, str]) -> subprocess.CompletedProcess[str]:
        env = os.environ.copy()
        env.pop("XDG_DATA_HOME", None)
        env.update({"HOME": str(self.home), "SHELL": "/bin/bash"})
        env.update(env_extra)
        return subprocess.run(
            ["sh", str(DESKTOP_INSTALL_SH)],
            env=env,
            capture_output=True,
            text=True,
        )

    def test_installs_verified_macos_app_and_browser(self):
        archive = make_macos_desktop_archive(
            b'#!/bin/sh\necho "$*" >> "$(dirname "$0")/calls"\necho \'owc 0.1.19\'\n'
        )
        digest = hashlib.sha256(archive).hexdigest()
        sums = f"{digest}  open-web-corpus-desktop-aarch64-apple-darwin.tar.gz\n".encode("utf-8")
        files = {
            "/latest/download/open-web-corpus-desktop-aarch64-apple-darwin.tar.gz": archive,
            "/latest/download/SHA256SUMS.txt": sums,
        }
        with StaticServer(files) as server, tempfile.TemporaryDirectory() as tmp:
            app_dir = Path(tmp) / "Applications"
            result = self.run_installer(
                {
                    "OWC_BASE_URL": server.url,
                    "OWC_APP_DIR": str(app_dir),
                    "OWC_OS": "Darwin",
                    "OWC_ARCH": "arm64",
                }
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            owc = app_dir / "Open Web Corpus.app" / "Contents" / "MacOS" / "owc"
            self.assertTrue(owc.is_file())
            calls = (owc.parent / "calls").read_text().splitlines()
            self.assertEqual(calls[-1], "browser install")

    def test_installs_verified_linux_app_launcher_and_browser(self):
        archive = make_linux_desktop_archive(
            b'#!/bin/sh\necho "$*" >> "$(dirname "$0")/calls"\necho \'owc 0.1.19\'\n'
        )
        digest = hashlib.sha256(archive).hexdigest()
        sums = f"{digest}  open-web-corpus-desktop-x86_64-unknown-linux-gnu.tar.gz\n".encode("utf-8")
        files = {
            "/latest/download/open-web-corpus-desktop-x86_64-unknown-linux-gnu.tar.gz": archive,
            "/latest/download/SHA256SUMS.txt": sums,
        }
        with StaticServer(files) as server, tempfile.TemporaryDirectory() as tmp:
            desktop_dir = Path(tmp) / "lib" / "open-web-corpus"
            bin_dir = Path(tmp) / "bin"
            data_home = Path(tmp) / "share"
            result = self.run_installer(
                {
                    "OWC_BASE_URL": server.url,
                    "OWC_DESKTOP_DIR": str(desktop_dir),
                    "OWC_INSTALL_DIR": str(bin_dir),
                    "XDG_DATA_HOME": str(data_home),
                    "OWC_OS": "Linux",
                    "OWC_ARCH": "x86_64",
                }
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertTrue((desktop_dir / "owc-desktop").is_file())
            self.assertTrue((desktop_dir / "owc").is_file())
            self.assertEqual((bin_dir / "open-web-corpus").resolve(), (desktop_dir / "owc-desktop").resolve())
            self.assertTrue((data_home / "icons" / "hicolor" / "128x128" / "apps" / "open-web-corpus.png").is_file())
            desktop_entry = (data_home / "applications" / "open-web-corpus.desktop").read_text(encoding="utf-8")
            self.assertIn(f'Exec="{desktop_dir}/owc-desktop"', desktop_entry)
            calls = (desktop_dir / "calls").read_text().splitlines()
            self.assertEqual(calls[-1], "browser install")

    def test_rejects_corrupted_desktop_archive_without_replacing_existing(self):
        archive = make_linux_desktop_archive(b"#!/bin/sh\necho 'owc 0.1.19'\n")
        bad_sums = b"0" * 64 + b"  open-web-corpus-desktop-x86_64-unknown-linux-gnu.tar.gz\n"
        files = {
            "/latest/download/open-web-corpus-desktop-x86_64-unknown-linux-gnu.tar.gz": archive,
            "/latest/download/SHA256SUMS.txt": bad_sums,
        }
        with StaticServer(files) as server, tempfile.TemporaryDirectory() as tmp:
            desktop_dir = Path(tmp) / "lib" / "open-web-corpus"
            desktop_dir.mkdir(parents=True)
            existing = desktop_dir / "owc"
            existing.write_bytes(b"#!/bin/sh\necho 'owc 0.1.18'\n")
            existing.chmod(0o755)
            result = self.run_installer(
                {
                    "OWC_BASE_URL": server.url,
                    "OWC_DESKTOP_DIR": str(desktop_dir),
                    "OWC_OS": "Linux",
                    "OWC_ARCH": "x86_64",
                }
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("checksum mismatch", result.stderr)
            out = subprocess.run([str(existing), "--version"], capture_output=True, text=True, check=True)
            self.assertEqual(out.stdout.strip(), "owc 0.1.18")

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


if __name__ == "__main__":
    unittest.main()
