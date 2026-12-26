from __future__ import annotations

import contextlib
import hashlib
import io
import ipaddress
import json
import os
import platform
import re
import shlex
import shutil
import subprocess
import sys
import time
import unittest
from pathlib import Path
from urllib.parse import quote

ROOT = Path(__file__).resolve().parent.parent
FOLDER = ROOT / "target" / "test-world"
IMAGE = os.environ.get("WORLD_IMAGE", "owc-world")
WORKTREE = hashlib.sha256(str(ROOT).encode()).hexdigest()[:6]
TARGET_VOLUME = "owc-world-target"
CARGO_VOLUME = "owc-world-cargo"
BROWSER_VOLUME = "owc-world-browser"
BROWSER_MOUNT = f"{BROWSER_VOLUME}:/browser:ro"
CANARY_PORT = 8082
CONTROL = "http://127.0.0.1:8081"
ROUTER = "router-1"
CARRIER = "carrier-1"
ROUTER_NAME = "home-router.test"
FETCH = ["python3", "/opt/fetch.py"]
PEER_LOG = "/tmp/owc-peer.log"
PEER_FOLDER = "/root/.local/share/owc/peer"
LOOKUP = "/tmp/lookup"
LOOKUP_DOMAIN = "dns.iroh.link"
EVENTS = 'cd "$HOME/.local/share/owc/peer/logs" 2>/dev/null && for f in logs.*.jsonl; do [ -f "$f" ] && cat "$f"; done; true'
PEER_READY_SECONDS = 15.0
PEER_PROBE_SECONDS = 2.0
READY = {"test": ["CMD", "test", "-f", "/tmp/ready"], "interval": "1s", "retries": 30}
ROUTER_MODES = ("closed", "upnp", "cgnat", "upnp_blocked", "symmetric")
MAX_ROUTERS = 4
GONE_SECONDS = 5.0
CUT_TABLE = "owc_cut"
SIDE_MARKS = ("af11", "af21")


class Missing(Exception):
    pass


class CommandFailed(Exception):
    def __init__(self, command, output):
        super().__init__(f"this command failed: {shlex.join(command)}\n{output or ''}".rstrip())
        self.output = output or ""


def shown_arguments(arguments):
    if any(word.startswith("owc3") for word in arguments):
        raise Missing("Use the join helper to send an invitation over standard input.")
    return arguments


def say(text):
    print(text, file=sys.stderr, flush=True)


def run(*command, input=None, shown=False, cwd=None):
    command = [str(word) for word in command]
    say("$ " + shlex.join(command))
    if shown:
        done = subprocess.run(command, cwd=cwd)
    else:
        done = subprocess.run(command, cwd=cwd, input=input, text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    if done.returncode != 0:
        raise CommandFailed(command, done.stdout)
    return done.stdout


def check_docker():
    if not shutil.which("docker"):
        raise Missing("Docker is not installed. The test world needs Docker with Compose: https://docs.docker.com/get-docker/")
    try:
        run("docker", "info")
    except CommandFailed as failed:
        if "permission denied" in failed.output.lower():
            raise Missing("This user may not use Docker. On Linux, add the user to the docker group and log in again.")
        raise Missing("Docker is installed but not running. Start it and try again.")
    try:
        run("docker", "compose", "version")
    except CommandFailed:
        raise Missing("Docker is here, but Compose is not. Install the Docker Compose plugin.")


def build_image():
    say("Building the image for the test server, the routers and the peers. The first time takes a minute or two.")
    run("docker", "build", "--quiet", "--tag", IMAGE, ROOT / "testworld" / "image")


def build_owc(release=False):
    flags = ["--release"] if release else []
    how = os.environ.get("BUILD") or ("host" if platform.system() == "Linux" else "container")
    if how == "host":
        if not shutil.which("cargo"):
            raise Missing("cargo is not installed, so owc cannot be built on this machine. Install Rust, or build in a container: BUILD=container")
        run("cargo", "build", *flags, "--bin", "owc", "--bin", "owc-ranking", shown=True, cwd=ROOT)
        target = Path(os.environ.get("CARGO_TARGET_DIR") or ROOT / "target").resolve()
    elif how == "container":
        version = re.search(r'channel\s*=\s*"([^"]+)"', (ROOT / "rust-toolchain.toml").read_text()).group(1)
        say("Building owc for Linux in a container. The first time takes a few minutes.")
        run("docker", "run", "--rm", "--volume", f"{ROOT}:/repo:ro", "--volume", f"{CARGO_VOLUME}:/usr/local/cargo/registry",
            "--volume", f"{TARGET_VOLUME}:/target", "--env", "CARGO_TARGET_DIR=/target", "--env", f"RUSTUP_TOOLCHAIN={version}",
            "--workdir", "/repo", f"rust:{version}-slim-trixie", "cargo", "build", *flags, "--locked", "--bin", "owc", "--bin", "owc-ranking", shown=True)
        target = TARGET_VOLUME
    else:
        raise Missing(f"BUILD is {how!r}. It can be host or container.")
    try:
        run("docker", "run", "--rm", "--volume", f"{target}:/target:ro", IMAGE,
            "/target/release/owc" if release else "owc", "--version")
    except CommandFailed as failed:
        raise Missing(f"The owc built here does not run in the peers' image:\n{failed.output}\nBuild it in a container instead: BUILD=container")
    return str(target)


def install_browser(mount, owc):
    run("docker", "volume", "create", BROWSER_VOLUME)
    commands = run("docker", "run", "--rm", "--volume", mount, IMAGE, owc, "--help")
    if not re.search(r"^\s+browser\s", commands, re.MULTILINE):
        say("This owc has no browser command, so its peers start without one.")
        return
    say("Installing the browser for the peers. The first time downloads about 130 MB.")
    run("docker", "run", "--rm", "--volume", mount, "--volume", f"{BROWSER_VOLUME}:/browser",
        "--env", "OWC_BROWSER_HOME=/browser", IMAGE, owc, "browser", "install", shown=True)


prepared_target = None
installed_browsers = set()


def prepare():
    global prepared_target
    if prepared_target is None:
        check_docker()
        build_image()
        prepared_target = build_owc()
    return prepared_target


def checked(name):
    if not re.fullmatch(r"[a-z0-9][a-z0-9-]*", name):
        raise Missing(f"A world's name is small letters, digits and hyphens. {name!r} is not.")
    return name


def internet(number):
    return f"30.77.{number}"


def home(number, index=0, legacy=False):
    if legacy:
        return f"192.168.{number + 1}"
    return f"192.168.{number * MAX_ROUTERS + index + 1}"


def cgnat(number):
    return f"100.64.{number}"


def free_number(router_count=1, numbers=range(60)):
    networks = run("docker", "network", "ls", "--quiet").split()
    listed = run("docker", "network", "inspect", "--format", "{{range .IPAM.Config}}{{.Subnet}} {{end}}", *networks)
    taken = [ipaddress.ip_network(text) for text in listed.split()]
    for number in numbers:
        prefixes = [internet(number), cgnat(number), *(home(number, idx) for idx in range(router_count))]
        wanted = [ipaddress.ip_network(f"{prefix}.0/24") for prefix in prefixes]
        if not any(one.version == 4 and one.overlaps(other) for one in taken for other in wanted):
            return number
    if len(numbers) == 1:
        raise Missing(f"The subnet {internet(numbers[0])}.0/24 used by the saved peers is busy.")
    raise Missing("Docker has no address range left for another world. Take one down: make world-down WORLD=<name>")


class World:
    target = None
    command_seconds = {}

    def __init__(self, peers=1, open_peers=0, router="closed", routers=None, auto_start=True):
        modes = [router] if routers is None else list(routers)
        if not modes or len(modes) > MAX_ROUTERS:
            raise Missing(f"A world needs 1..={MAX_ROUTERS} routers, got {len(modes)}")
        for mode in modes:
            if mode not in ROUTER_MODES:
                raise Missing(f"Unknown router mode {mode!r}. Expected one of: {', '.join(ROUTER_MODES)}")
        if len(modes) > 1 and "cgnat" in modes:
            raise Missing("cgnat mode is only supported with a single router")
        self.home_peers = [f"laptop-{number}" for number in range(1, peers + 1)]
        self.open_peers = [f"open-{number}" for number in range(1, open_peers + 1)]
        self.peers = [*self.home_peers, *self.open_peers]
        self.routers = modes
        self.router = modes[0]
        self.legacy_home = False
        self.auto_start = auto_start
        self.test_settings = {}
        self.name = None
        self.number = None

    @classmethod
    def named(cls, name):
        world = cls()
        world.name = checked(name)
        if (world.folder / "world.json").exists():
            saved = json.loads((world.folder / "world.json").read_text())
            world.number = saved["number"]
            world.legacy_home = "routers" not in saved
            world.routers = saved.get("routers") or [saved["router"]]
            world.router = world.routers[0]
            world.home_peers = saved["home_peers"]
            world.open_peers = saved["open_peers"]
            world.peers = [*world.home_peers, *world.open_peers]
        return world

    def must_be_up(self):
        if self.number is None:
            raise Missing(f"No world named {self.name} is up. Start one: make world-up{self.setting}")
        return self

    @property
    def setting(self):
        return "" if self.name == "default" else f" WORLD={self.name}"

    @property
    def project(self):
        saved = self.folder / "world.json"
        if saved.exists():
            return json.loads(saved.read_text()).get("project", f"owc-world-{self.name}")
        return f"owc-world-{WORKTREE}-{self.name}"

    @property
    def folder(self):
        return FOLDER / self.name

    @property
    def server_address(self):
        return f"{internet(self.number)}.10"

    @property
    def router_outside(self):
        return self.router_outside_for(0)

    def router_name(self, index):
        return f"router-{index + 1}"

    def home_network_name(self, index):
        return "home" if index == 0 else f"home-{index + 1}"

    def router_index_for(self, peer):
        return self.home_peers.index(peer) % len(self.routers)

    def router_outside_for(self, index):
        if self.routers[index] == "cgnat":
            return f"{cgnat(self.number)}.20"
        return f"{internet(self.number)}.{20 + index}"

    def router_address_for_index(self, index):
        return f"{home(self.number, index, legacy=self.legacy_home)}.1"

    def router_address_for(self, peer):
        return self.router_address_for_index(self.router_index_for(peer))

    @property
    def carrier_outside(self):
        return f"{internet(self.number)}.20"

    @property
    def carrier_inside(self):
        return f"{cgnat(self.number)}.1"

    @property
    def router_address(self):
        return self.router_address_for_index(0)

    def peer_address(self, peer):
        if peer in self.open_peers:
            slot = 11 + self.open_peers.index(peer)
            return f"{internet(self.number)}.{slot if slot < 20 else slot + MAX_ROUTERS}"
        peer_idx = self.home_peers.index(peer)
        router_idx = self.router_index_for(peer)
        slot = peer_idx // len(self.routers)
        return f"{home(self.number, router_idx, legacy=self.legacy_home)}.{11 + slot}"

    def container(self, service):
        return f"{self.project}-{service}"

    def router_services(self):
        names = [self.router_name(idx) for idx in range(len(self.routers))]
        if self.router == "cgnat":
            names.append(CARRIER)
        return names

    def compose(self, target):
        closed = lambda prefix: {"driver": "macvlan", "internal": True,
                                 "ipam": {"config": [{"subnet": f"{prefix}.0/24", "gateway": f"{prefix}.254"}]}}
        networks = {"internet": closed(internet(self.number))}
        for idx in range(len(self.routers)):
            networks[self.home_network_name(idx)] = closed(home(self.number, idx))
        if self.router == "cgnat":
            networks["cgnat"] = closed(cgnat(self.number))

        services = {
            "server": {
                "working_dir": "/repo",
                "volumes": [f"{ROOT}:/repo:ro"],
                "command": ["python3", "-m", "testserver", "--bind", "0.0.0.0", "--port", "80", "--control-port", "8081",
                            "--canary-port", str(CANARY_PORT), "--no-replay", "--log", "/tmp/requests.jsonl"],
                "healthcheck": {**READY, "test": ["CMD", *FETCH, CONTROL + "/"]},
                "networks": {"internet": {"ipv4_address": self.server_address}},
            },
        }
        for idx, mode in enumerate(self.routers):
            home_net = self.home_network_name(idx)
            inside = self.router_address_for_index(idx)
            outside = self.router_outside_for(idx)
            if mode == "cgnat":
                router_cmd = ["/opt/router.sh", cgnat(self.number) + ".", inside, "80", "cgnat", self.carrier_inside]
                router_nets = {"cgnat": {"ipv4_address": outside}, home_net: {"ipv4_address": inside}}
            else:
                router_cmd = ["/opt/router.sh", internet(self.number) + ".", inside, "80", mode]
                router_nets = {"internet": {"ipv4_address": outside}, home_net: {"ipv4_address": inside}}
            services[self.router_name(idx)] = {
                "cap_add": ["NET_ADMIN"],
                "sysctls": {"net.ipv4.ip_forward": "1"},
                "command": router_cmd,
                "healthcheck": READY,
                "networks": router_nets,
            }
        if self.router == "cgnat":
            services[CARRIER] = {
                "cap_add": ["NET_ADMIN"],
                "sysctls": {"net.ipv4.ip_forward": "1"},
                "command": ["/opt/router.sh", internet(self.number) + ".", self.carrier_inside, "80", "closed"],
                "healthcheck": READY,
                "networks": {"internet": {"ipv4_address": self.carrier_outside}, "cgnat": {"ipv4_address": self.carrier_inside}},
            }
        for peer in self.home_peers:
            home_net = self.home_network_name(self.router_index_for(peer))
            services[peer] = {
                "volumes": [f"{target}:/target:ro", BROWSER_MOUNT],
                "environment": self.browser_environment(),
                "command": ["python3", "-u", "/opt/canary.py", str(CANARY_PORT), "127.0.0.1", "::1"],
                "healthcheck": READY,
                "networks": {home_net: {"ipv4_address": self.peer_address(peer)}},
            }
        for peer in self.open_peers:
            services[peer] = {
                "volumes": [f"{target}:/target:ro", BROWSER_MOUNT],
                "environment": self.browser_environment(),
                "command": ["python3", "-u", "/opt/canary.py", str(CANARY_PORT), "127.0.0.1", "::1"],
                "healthcheck": READY,
                "networks": {"internet": {"ipv4_address": self.peer_address(peer)}},
            }
        for service, settings in services.items():
            settings.update(image=IMAGE, container_name=self.container(service))
        described = {"name": self.project, "services": services, "networks": networks,
                     "volumes": {BROWSER_VOLUME: {"external": True}}}
        if target == TARGET_VOLUME:
            described["volumes"][TARGET_VOLUME] = {"external": True}
        return described

    def browser_environment(self):
        return {
            "OWC_BROWSER_HOME": "/browser",
            "OWC_TEST_CHECK_PAGES": f"http://{self.server_address}:8081/",
            "OWC_TEST_NO_SANDBOX": "1",
        }

    def owc_for_install(self, target):
        return f"{target}:/target:ro", "owc"

    def up(self, name="default", numbers=range(60)):
        self.name = checked(name)
        target = self.target or prepare()
        install = self.owc_for_install(target)
        if install not in installed_browsers:
            install_browser(*install)
            installed_browsers.add(install)
        self.down()
        self.number = free_number(len(self.routers), numbers)
        self.folder.mkdir(parents=True)
        (self.folder / "compose.yaml").write_text(json.dumps(self.compose(target), indent=2) + "\n")
        try:
            run("docker", "compose", "--file", self.folder / "compose.yaml", "up", "--detach", "--wait")
            names = [entry["host"] for entry in self.hosts()["hosts"]]
            internet_hosts = "".join(f"{self.server_address} {name}\n" for name in names)
            for peer in self.home_peers:
                gateway = self.router_address_for(peer)
                home_hosts = internet_hosts + f"{gateway} {ROUTER_NAME}\n"
                run("docker", "run", "--rm", "--network", f"container:{self.container(peer)}", "--cap-add", "NET_ADMIN",
                    IMAGE, "ip", "route", "replace", "default", "via", gateway)
                run("docker", "exec", "--interactive", self.container(peer), "sh", "-c", "cat >> /etc/hosts", input=home_hosts)
            for peer in self.open_peers:
                run("docker", "exec", "--interactive", self.container(peer), "sh", "-c", "cat >> /etc/hosts", input=internet_hosts)
            if self.auto_start:
                for peer in self.peers:
                    self.start_peer(peer)
        except BaseException:
            self.save_logs()
            self.down(keep_folder=True)
            say(f"The world did not start. What its containers printed is in {self.folder.relative_to(ROOT)}/")
            raise
        (self.folder / "world.json").write_text(json.dumps({
            "number": self.number,
            "project": self.project,
            "peers": self.peers,
            "home_peers": self.home_peers,
            "open_peers": self.open_peers,
            "router": self.router,
            "routers": self.routers,
        }))

    def start_lookup(self):
        server = self.container("server")
        run("docker", "exec", server, "mkdir", "-p", LOOKUP)
        run("docker", "exec", "--detach", server, "python3", "/opt/lookup.py", LOOKUP)
        for peer in self.peers:
            run("docker", "exec", "-i", self.container(peer), "sh", "-c", "cat > /etc/resolv.conf",
                input=f"nameserver {self.server_address}\n")

    def publish(self, peer):
        read = lambda name: json.loads(run("docker", "exec", self.container(peer), "cat", f"{PEER_FOLDER}/{name}"))
        peer_id, port = read("network.json")["peer"], read("iroh-ports.json")[0]
        bits = f"{int(peer_id, 16) << 4:0260b}"
        name = "".join("ybndrfg8ejkmcpqxot1uwisza345h769"[int(bits[at:at + 5], 2)] for at in range(0, 260, 5))
        run("docker", "exec", "-i", self.container("server"), "sh", "-c", 'cat > "$0"',
            f"{LOOKUP}/_iroh.{name}.{LOOKUP_DOMAIN}", input=f"addr={self.peer_address(peer)}:{port}\n")

    def known(self, peer):
        if peer not in self.peers:
            raise Missing(f"This world has no peer named {peer!r}. Its peers: {', '.join(self.peers)}")
        return peer

    def start_peer(self, peer, *extra_args):
        container = self.container(self.known(peer))
        if not self.wait_until_owc_is_gone(peer):
            raise Missing(f"owc is still running on {peer}. Stop it or kill it first.")
        if not (self.folder / f"{peer}.start.json").exists():
            run("docker", "exec", container, "owc", "network", "create", "--yes", "--no-start")
        cmd = shlex.join(["owc", "peer", "run", *extra_args])
        run("docker", "exec", "--detach", container, "sh", "-c", f"{cmd} >> {PEER_LOG} 2>&1")
        deadline = time.monotonic() + PEER_READY_SECONDS
        last_output = ""
        probe = ["docker", "exec", container, "owc", "status"]
        while time.monotonic() < deadline:
            try:
                done = subprocess.run(
                    probe,
                    text=True,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.STDOUT,
                    timeout=PEER_PROBE_SECONDS,
                )
            except subprocess.TimeoutExpired:
                last_output = f"owc status timed out after {PEER_PROBE_SECONDS:.0f}s"
            else:
                if done.returncode == 0:
                    (self.folder / f"{peer}.start.json").write_text(json.dumps(list(extra_args)))
                    return
                last_output = (done.stdout or "").strip()
            time.sleep(0.1)
        peer_log = ""
        with contextlib.suppress(CommandFailed):
            peer_log = run("docker", "exec", container, "cat", PEER_LOG)
        details = f"{peer} did not become ready within {PEER_READY_SECONDS:.0f}s"
        if last_output:
            details += f"\nlast status probe:\n{last_output}"
        if peer_log:
            details += f"\npeer log:\n{peer_log}"
        raise CommandFailed(["owc", "peer", "run", *extra_args], details)

    def owc_running(self, peer):
        found = subprocess.run(["docker", "exec", self.container(peer), "pidof", "owc"],
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        return found.returncode == 0

    def wait_until_owc_is_gone(self, peer):
        deadline = time.monotonic() + GONE_SECONDS
        while self.owc_running(peer):
            if time.monotonic() > deadline:
                return False
            time.sleep(0.1)
        return True

    def kill_peer(self, peer):
        container = self.container(self.known(peer))
        if not self.owc_running(peer):
            raise Missing(f"owc is not running on {peer}, so there is nothing to kill.")
        deadline = time.monotonic() + GONE_SECONDS
        while self.owc_running(peer):
            if time.monotonic() > deadline:
                raise Missing(f"owc on {peer} was killed, but is still there after {GONE_SECONDS:.0f}s.")
            subprocess.run(["docker", "exec", container, "sh", "-c", "kill -KILL $(pidof owc)"],
                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            time.sleep(0.1)

    def start_again(self, peer):
        started = self.folder / f"{self.known(peer)}.start.json"
        if not started.exists():
            raise Missing(f"{peer} was never started, so it cannot be started again.")
        self.start_peer(peer, *json.loads(started.read_text()))

    def set_rules(self, peer, rules):
        run("docker", "run", "--rm", "--interactive", "--network", f"container:{self.container(peer)}",
            "--cap-add", "NET_ADMIN", IMAGE, "nft", "-f", "-",
            input=f"add table ip {CUT_TABLE}\ndelete table ip {CUT_TABLE}\n{rules}")

    def cut(self, side, other_side=None, without_server=()):
        side = [self.known(peer) for peer in side]
        other_side = [self.known(peer) for peer in other_side or []] or [peer for peer in self.peers if peer not in side]
        if not side or not other_side or set(side) & set(other_side):
            raise Missing(f"A cut needs two sides with no peer in both. Got {', '.join(side)} and {', '.join(other_side)}.")
        for peer in without_server:
            if peer not in side + other_side:
                raise Missing(f"{peer} is on neither side of the cut, so it cannot be cut from the test server.")
        marks = {**{peer: SIDE_MARKS for peer in side}, **{peer: SIDE_MARKS[::-1] for peer in other_side}}
        for peer in self.peers:
            if peer not in marks:
                self.set_rules(peer, "")
                continue
            mine, theirs = marks[peer]
            server = peer in without_server
            leaving = f"ip daddr {self.server_address} drop; " * server
            arriving = f"ip saddr {self.server_address} drop; " * server
            self.set_rules(peer, (
                f"table ip {CUT_TABLE} {{\n"
                f"  chain leaving {{ type filter hook output priority -10; {leaving}ip dscp set {mine}; }}\n"
                f"  chain arriving {{ type filter hook input priority -10; {arriving}ip dscp {theirs} drop; }}\n"
                "}\n"
            ))

    def mend(self):
        for peer in self.peers:
            self.set_rules(peer, "")

    def down(self, keep_folder=False):
        run("docker", "compose", "--project-name", self.project, "down", "--timeout", "1")
        self.number = None
        if not keep_folder:
            shutil.rmtree(self.folder, ignore_errors=True)

    def control(self, target):
        return run("docker", "exec", self.container("server"), *FETCH, CONTROL + target)

    def hosts(self):
        return json.loads(self.control("/hosts"))

    def requests(self):
        return [json.loads(line) for line in self.control("/log").splitlines() if line]

    def expected(self, pattern):
        return set(json.loads(self.control("/expected?pattern=" + quote(pattern, safe="")))["addresses"])

    def join(self, peer, ticket, *arguments):
        args = ["join", "--stdin", "--yes", *arguments]
        code, printed = self.run_owc(peer, args, ticket=ticket)
        if code != 0:
            raise CommandFailed(["owc", *args], printed)

    def replace_file(self, peer, path, text):
        run("docker", "exec", "-i", self.container(peer), "sh", "-c", 'cat > "$0.new" && mv "$0.new" "$0"', path, input=text)

    def run_owc(self, peer, arguments, show_invitation=False, ticket=None):
        self.known(peer)
        prefix = ["docker", "exec"]
        if self.test_settings:
            prefix.extend(["--env", "OWC_TEST_SETTINGS=" + json.dumps(self.test_settings)])
        prefix.append(self.container(peer))
        if arguments and arguments[0] in self.command_seconds:
            prefix.extend(["timeout", "--kill-after=5", str(self.command_seconds[arguments[0]])])
        prefix.append("owc")
        if ticket is not None:
            prefix.insert(2, "-i")
        command = [*prefix, *arguments]
        shown = shown_arguments(arguments)
        invitation = "network" in arguments and "invite" in arguments
        say("$ " + shlex.join([*prefix, *shown]))
        printed = ""
        with subprocess.Popen(command, text=True, stdin=subprocess.PIPE if ticket is not None else None,
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT) as process:
            if ticket is not None:
                process.stdin.write(ticket)
                process.stdin.close()
            for line in process.stdout:
                if not invitation or show_invitation:
                    sys.stdout.write(line)
                    sys.stdout.flush()
                printed += line
        if invitation:
            return process.returncode, printed
        code = process.returncode
        with open(self.folder / f"{peer}.log", "a") as log:
            log.write(f"$ owc {shlex.join(shown)}\n{printed}")
        return code, printed

    def owc(self, peer, *arguments):
        code, printed = self.run_owc(peer, arguments)
        if code != 0:
            raise CommandFailed(["owc", *shown_arguments(arguments)], printed)
        return printed

    @staticmethod
    def captured(printed):
        return {line.split(" ")[2] for line in printed.splitlines() if re.fullmatch(r"\S+Z \d{3} \S+", line)}

    def fetch_without_owc(self, peer, address):
        return run("docker", "exec", self.container(peer), *FETCH, address)

    def send_udp_without_owc(self, peer, address, port):
        script = (
            "import socket, sys; "
            "family = socket.AF_INET6 if ':' in sys.argv[1] else socket.AF_INET; "
            "s = socket.socket(family, socket.SOCK_DGRAM); "
            "s.sendto(b'canary-ping', (sys.argv[1], int(sys.argv[2]))); "
            "s.close()"
        )
        return run("docker", "exec", self.container(peer), "python3", "-c", script, address, str(port))

    def router_mappings(self):
        if self.router == "cgnat":
            output = run("docker", "exec", self.container(ROUTER), "cat", "/tmp/cgnat_mappings.log")
            return [line.strip() for line in output.splitlines() if line.strip()]
        output = run("docker", "exec", self.container(ROUTER), "nft", "list", "chain", "inet", "filter", "prerouting_miniupnpd")
        return [line.strip() for line in output.splitlines() if "dnat" in line]

    def change_router_outside_ip(self, new_host_octet=21):
        prefix = f"{internet(self.number)}."
        old_ip = self.router_outside
        new_ip = f"{prefix}{new_host_octet}"
        script = (
            f"IFACE=$(ip -o -4 addr | awk -v p='{prefix}' 'index($4, p) == 1 {{print $2; exit}}'); "
            f"ip link set dev \"$IFACE\" down && "
            f"ip addr del {old_ip}/24 dev \"$IFACE\" && "
            f"ip addr add {new_ip}/24 dev \"$IFACE\" && "
            f"ip link set dev \"$IFACE\" up"
        )
        run("docker", "exec", self.container(ROUTER), "sh", "-c", script)
        return new_ip

    def reboot_router(self, keep_upnp=False):
        prefix = f"{cgnat(self.number)}." if self.router == "cgnat" else f"{internet(self.number)}."
        parts = [
            "set -e",
            "if [ -f /tmp/miniupnpd.pid ]; then kill $(cat /tmp/miniupnpd.pid) 2>/dev/null || true; rm -f /tmp/miniupnpd.pid; fi",
            "nft flush chain inet filter prerouting_miniupnpd 2>/dev/null || true",
            "nft flush chain inet filter postrouting_miniupnpd 2>/dev/null || true",
            "nft flush chain inet filter miniupnpd 2>/dev/null || true",
            "conntrack -F 2>/dev/null || true",
        ]
        if keep_upnp:
            parts.extend([
                "miniupnpd -f /tmp/miniupnpd.conf -P /tmp/miniupnpd.pid -4",
                "tries=0",
                f"until python3 /opt/fetch.py 'http://{self.router_address}:5000/rootDesc.xml' > /dev/null 2>&1; do "
                "tries=$((tries + 1)); [ $tries -le 100 ] || exit 1; sleep 0.1; done",
            ])
        else:
            parts.extend([
                f"OUTSIDE=$(ip -o -4 addr | awk -v p='{prefix}' 'index($4, p) == 1 {{print $2; exit}}')",
                "nft flush chain ip router passing",
                "nft add rule ip router passing iifname \"$OUTSIDE\" ct state established,related accept",
                "nft add rule ip router passing iifname \"$OUTSIDE\" drop",
            ])
        run("docker", "exec", self.container(ROUTER), "sh", "-c", "; ".join(parts))

    def block_inbound(self, peer):
        self.known(peer)
        rules = (
            "table ip peer_fw {\n"
            "  chain inbound {\n"
            "    type filter hook input priority 0; policy drop;\n"
            "    iif lo accept;\n"
            "    ct state established,related accept;\n"
            "  }\n"
            "}\n"
        )
        run(
            "docker", "run", "--rm", "--interactive",
            "--network", f"container:{self.container(peer)}",
            "--cap-add", "NET_ADMIN", IMAGE, "nft", "-f", "-",
            input=rules,
        )

    def canary_requests(self):
        requests = {}
        for service in [*self.router_services(), *self.peers]:
            printed = run("docker", "logs", self.container(service))
            requests[service] = [line for line in printed.splitlines() if line.startswith("REQUEST ")]
        return requests

    def events_on(self, peer):
        lines = []
        for text in run("docker", "exec", self.container(peer), "sh", "-c", EVENTS).splitlines():
            with contextlib.suppress(json.JSONDecodeError):
                lines.append({"on": peer, **json.loads(text)})
        return lines

    def events(self):
        return sorted(
            (line for peer in self.peers for line in self.events_on(peer)),
            key=lambda line: line.get("timestamp", ""),
        )

    def logs(self, peer):
        self.known(peer)
        log = self.folder / f"{peer}.log"
        return log.read_text() if log.exists() else ""

    def status(self):
        listed = run("docker", "ps", "--all", "--filter", f"label=com.docker.compose.project={self.project}",
                     "--format", "{{.Names}}\t{{.Status}}")
        states = dict(line.split("\t") for line in listed.splitlines())
        rows = [("test server", "server", self.server_address)]
        for idx, mode in enumerate(self.routers):
            rows.append((
                "home router",
                self.router_name(idx),
                f"{self.router_outside_for(idx)} and {self.router_address_for_index(idx)} ({mode})",
            ))
        if self.router == "cgnat":
            rows.append(("carrier nat", CARRIER, f"{self.carrier_outside} and {self.carrier_inside}"))
        rows += [
            ("peer", peer, f"{self.peer_address(peer)}, behind {self.router_name(self.router_index_for(peer))}")
            for peer in self.home_peers
        ]
        rows += [("open peer", peer, f"{self.peer_address(peer)}, direct") for peer in self.open_peers]
        table = [f"world {self.name}"]
        for kind, service, addresses in rows:
            table.append(f"  {kind:<12} {service:<10} {addresses:<36} {states.get(self.container(service), 'not there')}")
        return "\n".join(table)

    def save_logs(self):
        with contextlib.suppress(CommandFailed):
            (self.folder / "requests.jsonl").write_text(self.control("/log"))
        for service in ["server", *self.router_services(), *self.peers]:
            with contextlib.suppress(CommandFailed):
                (self.folder / f"{service}.container.log").write_text(run("docker", "logs", self.container(service)))
        lines = []
        for peer in self.peers:
            with contextlib.suppress(CommandFailed):
                lines.extend(self.events_on(peer))
        lines.sort(key=lambda line: line.get("timestamp", ""))
        (self.folder / "events.jsonl").write_text("".join(json.dumps(line) + "\n" for line in lines))
        for peer in self.peers:
            with contextlib.suppress(CommandFailed):
                (self.folder / f"{peer}.peer.log").write_text(
                    run("docker", "exec", self.container(peer), "cat", PEER_LOG)
                )


def offer_line(row):
    words = ["offer", row["peerId"], row["fleetId"], row["storageOffered"] or 0,
             row.get("cpuMillicores") or 0, row.get("memoryBytes") or 0]
    words += ["renders"] if row.get("rendersPages") else []
    words += ["data-centre"] if row.get("dataCentre") else []
    words += ["slow-disk"] if row.get("slowDisk") else []
    if row.get("connection"):
        words.append(f"connection={('relayed', 'mixed', 'direct').index(row['connection'])}")
    words += [f"{name}={row[key]}" for name, key in (("step", "reliabilityStep"), ("total", "totalStep"))
              if row.get(key) is not None]
    return " ".join(map(str, words))


class WorldTest(unittest.TestCase):
    world = None
    maxDiff = None

    def setUp(self):
        if not os.environ.get("OWC_WORLD_TEST"):
            self.fail(f"This test builds OWC and starts Docker. Run it with: make world-test TEST={self._testMethodName}")
        name = re.sub(r"(?<!^)(?=[A-Z])", "-", type(self).__name__).lower()
        prefix = os.environ.get("WORLD_PREFIX", "")
        self.world.up(prefix + name, range(59, -1, -1) if prefix else range(60))

    def board(self, ids, offer=None):
        deadline = time.monotonic() + 90
        while True:
            boards = [json.loads(self.world.owc(p, 'board', '--json'))['board'] for p in ids]
            offers = {r['peerId']: r['storageOffered'] for r in boards[0]}
            if (len(offers) == len(ids) and all(b == boards[0] for b in boards)
                    and all(row.get('rendersPages') for row in boards[0])
                    and (offer is None or offer in offers.items())):
                break
            self.assertLess(time.monotonic(), deadline, [len(b) for b in boards])
            time.sleep(0.2)
        return boards[0]

    def ranking(self, first, board, sites, job='archive'):
        lines = [f'job {job}']
        lines += [offer_line(row) for row in board]
        lines += [f'key {site}' for site in sites]
        result = run('docker', 'exec', '-i', self.world.container(first), '/target/debug/owc-ranking',
                     input='\n'.join(lines) + '\n')
        return {site: group for site, *group in (line.split() for line in result.splitlines()[1:])}

    def wait_for_count(self, peer, query, expected, timeout=5):
        deadline = time.monotonic() + timeout
        while True:
            try:
                answer = self.world.owc(peer, "sql", query)
            except CommandFailed as error:
                missing = re.fullmatch(r"owc: 0 of 1 peers answered; no holder could be read for ([^,\s]+)\n?", error.output)
                if not missing or f"site='{missing[1]}'" not in query or time.monotonic() >= deadline:
                    raise
            else:
                count = int(answer.splitlines()[1])
                if count >= expected or time.monotonic() >= deadline:
                    self.assertEqual(count, expected, answer)
                    return
            time.sleep(0.1)

    def run(self, result=None):
        result = result or self.defaultTestResult()
        problems = len(result.failures) + len(result.errors)
        self.world.name = None
        try:
            super().run(result)
        finally:
            self.clear_up(failed=len(result.failures) + len(result.errors) > problems)
        return result

    def clear_up(self, failed):
        world = self.world
        if world.name is None:
            return
        is_up = world.number is not None
        keep = failed and is_up and bool(os.environ.get("KEEP"))
        kept_logs = FOLDER / "_failed" / self.id()
        with contextlib.redirect_stderr(io.StringIO()):
            if failed and is_up:
                world.save_logs()
            if not keep:
                world.down(keep_folder=failed)
            if failed and not keep and world.folder.exists():
                shutil.rmtree(kept_logs, ignore_errors=True)
                kept_logs.parent.mkdir(parents=True, exist_ok=True)
                shutil.move(world.folder, kept_logs)
        if keep:
            say(f"\nThe world of this test is still up. Look around in it, then take it down:\n"
                f"  make world-status{world.setting}\n  make world-owc{world.setting} PEER=laptop-1 ARGS=\"...\"\n"
                f"  make world-requests{world.setting}\n  make world-down{world.setting}")
        elif failed:
            say(f"\nWhat this test's world printed is in {kept_logs.relative_to(ROOT)}/")
