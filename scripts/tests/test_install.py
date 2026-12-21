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
INSTALL_SH = ROOT / "site" / "public" / "install.sh"


def make_archive(binary_body: bytes) -> bytes:
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w:gz") as tar:
        info = tarfile.TarInfo("owc")
        info.size = len(binary_body)
        info.mode = 0o755
        tar.addfile(info, io.BytesIO(binary_body))
    return buf.getvalue()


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
            ["sh", str(INSTALL_SH)],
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

    def test_site_download_links_match_release_workflow(self):
        import re

        index_html = (ROOT / "site" / "public" / "index.html").read_text(encoding="utf-8")
        workflow = (ROOT / ".github" / "workflows" / "release.yml").read_text(encoding="utf-8")
        targets = set(re.findall(r"target:\s*([a-z0-9_-]+)", workflow))
        expected_assets = {"SHA256SUMS.txt"}
        for target in targets:
            expected_assets.add(f"owc-{target}.tar.gz")
            if "apple-darwin" in target:
                expected_assets.add(f"Open-Web-Corpus-{target}.dmg")
            elif "linux" in target:
                expected_assets.add(f"Open-Web-Corpus-{target}.deb")
                expected_assets.add(f"Open-Web-Corpus-{target}.AppImage")
        linked = set(re.findall(r"releases/latest/download/([A-Za-z0-9._-]+)", index_html))
        self.assertTrue(linked)
        self.assertTrue(linked.issubset(expected_assets), f"unexpected links: {linked - expected_assets}")


if __name__ == "__main__":
    unittest.main()
