import os
import re
import select
import socket
import stat
import subprocess
import tempfile
import time
from contextlib import contextmanager
from pathlib import Path

from .world import ROOT, TARGET_VOLUME

CLIENT = ROOT / "target/debug/examples/ssh_proof"


def run(*args, **kwargs):
    return subprocess.check_output(args, text=True, timeout=30, **kwargs).strip()


@contextmanager
def child(*args, **kwargs):
    with subprocess.Popen(args, text=True, **kwargs) as process:
        try:
            yield process
        finally:
            if process.poll() is None:
                process.kill()
            process.wait(timeout=5)


def wait_for(check, message):
    deadline = time.monotonic() + 10
    while not check():
        if time.monotonic() > deadline:
            raise RuntimeError(message)
        time.sleep(0.05)


def field(text, name):
    return re.search(rf"^{name} ([a-f0-9]{{64}})$", text, re.MULTILINE)[1]


def prove(folder, container):
    def linux(*args, **kwargs):
        return run("docker", "exec", "-i", container, *args, **kwargs)

    def connected():
        return any(
            line.split()[5] == "03" and line.endswith(" " + remote)
            for line in linux("cat", "/proc/net/unix").splitlines()
        )

    key = folder / "key"
    run("ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", key)
    linux("ssh-keygen", "-A")
    linux(
        "sh",
        "-c",
        "mkdir -p -m700 /root/.ssh && cat > /root/.ssh/authorized_keys",
        input=key.with_suffix(".pub").read_text(),
    )
    known = folder / "known_hosts"
    known.write_text("proof " + linux("cat", "/etc/ssh/ssh_host_ed25519_key.pub") + "\n")
    ssh = [
        "ssh",
        "-F",
        "/dev/null",
        "-T",
        "-i",
        key,
        "-oBatchMode=yes",
        "-oIdentitiesOnly=yes",
        "-oIdentityAgent=none",
        "-oStrictHostKeyChecking=yes",
        f"-oUserKnownHostsFile={known}",
        f"-oProxyCommand=exec docker exec -i {container} /usr/sbin/sshd -i",
    ]
    home = run(*ssh, "root@proof", 'printf %s "$HOME"')
    remote = f"{home}/.local/share/owc/networks/proof/run/owc.sock"
    created = linux("owc", "network", "create", "proof")
    ids = field(created, "network id"), field(created, "peer")
    print(created, flush=True)
    local = folder / "socket"
    env = dict(os.environ, HOME=str(folder))

    def expect(client, message):
        if not select.select([client.stdout], [], [], 30)[0] or client.stdout.readline().strip() != message:
            raise RuntimeError(f"expected {message}")

    def check(action, *args, interrupt=None):
        with child(
            CLIENT, action, local, *args, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE
        ) as client:
            if action in ("cancel", "break"):
                expect(client, "streaming")
                if not connected():
                    raise RuntimeError("no live query socket before interruption")
                if interrupt is not None:
                    interrupt.kill()
                    interrupt.wait(timeout=5)
                client.stdin.write(action + "\n")
                client.stdin.flush()
                if action == "cancel":
                    expect(client, "cancelled")
                    wait_for(lambda: not connected(), "peer retained the cancelled query socket")
                    client.stdin.write("released\n")
                    client.stdin.flush()
            output, _ = client.communicate(timeout=30)
            if client.returncode:
                raise RuntimeError(f"{action} failed: {client.returncode}")
            wait_for(lambda: not connected(), f"{action}: peer retained the query socket")
            print(action, output.strip() or "passed", flush=True)

    with socket.socket(socket.AF_UNIX) as listener:
        listener.bind(str(local))
        listener.listen()
        listener.settimeout(10)
        with child(CLIENT, "status", local, *ids, env=env) as client:
            stream, _ = listener.accept()
            with (
                stream,
                child(
                    *ssh,
                    "root@proof",
                    "/target/debug/examples/ssh_proof",
                    "relay",
                    remote,
                    stdin=stream,
                    stdout=stream,
                ) as relay,
            ):
                stream.close()
                if client.wait(timeout=15) or relay.wait(timeout=10):
                    raise RuntimeError("stdio status failed")
    local.unlink()
    print("stdio status passed", flush=True)

    @contextmanager
    def forward():
        try:
            with child(
                *ssh,
                "-N",
                "-oExitOnForwardFailure=yes",
                "-oStreamLocalBindMask=0177",
                "-L",
                f"{local}:{remote}",
                "root@proof",
            ) as process:
                wait_for(lambda: local.is_socket() or process.poll() is not None, "no forwarded socket")
                if process.poll() is not None:
                    raise RuntimeError("SSH exited before forwarding")
                if stat.S_IMODE(local.stat().st_mode) & 0o077 or stat.S_IMODE(folder.stat().st_mode) != 0o700:
                    raise RuntimeError("forwarded socket is not private")
                yield process
        finally:
            local.unlink(missing_ok=True)

    with forward() as tunnel:
        check("status", *ids)
        check("stream")
        check("cancel")
        check("status", *ids)
        check("break", interrupt=tunnel)
    with forward():
        check("status", *ids)
        member = field(linux("owc", "network", "create", "other", "--no-start"), "member")
        linux("owc", "--network", "proof", "member", "approve", member)
        check("admin", member)
    record = linux("owc", "--network", "proof", "network", "show")
    if member not in re.search(r"^admins = (.*)$", record, re.MULTILINE)[1].split(", "):
        raise RuntimeError("missing admin")
    status = linux("owc", "--network", "proof", "status")
    if field(status, "peer") != ids[1] or (folder / ".local").exists() or local.exists():
        raise RuntimeError("unexpected peer or local state")
    print("Linux confirmed admin", member, "and running peer", ids[1])


def main():
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="owc-") as tmp:
        container = run(
            "docker",
            "run",
            "-d",
            "--network",
            "none",
            "-v",
            f"{TARGET_VOLUME}:/target:ro",
            "owc-ssh-proof:180",
            "sleep",
            "infinity",
        )
        try:
            prove(Path(tmp), container)
        finally:
            run("docker", "rm", "-f", container)


if __name__ == "__main__":
    main()
