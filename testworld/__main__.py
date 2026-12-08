from __future__ import annotations

import os
import shlex
import sys
import unittest

from .world import ROOT, CommandFailed, Missing, World


def setting(name, otherwise=""):
    return os.environ.get(name) or otherwise


def as_arguments(words):
    return ", ".join(repr(word) for word in words)


def up():
    world = World(peers=int(setting("PEERS", "1")))
    world.up(setting("WORLD", "default"))
    print(world.status())
    print("\nTry: make world-owc ARGS=\"crawl 'http://big.test/*' --limit 5\"")


def down():
    world = World()
    world.name = setting("WORLD", "default")
    world.down()


def status():
    print(World.named(setting("WORLD", "default")).status())


def owc():
    peer = setting("PEER", "laptop-1")
    words = shlex.split(setting("ARGS"))
    code, _ = World.named(setting("WORLD", "default")).run_owc(peer, words)
    print(f"in a test: self.world.owc({as_arguments([peer, *words])})", file=sys.stderr)
    sys.exit(code)


def logs():
    world = World.named(setting("WORLD", "default"))
    for peer in [setting("PEER")] if setting("PEER") else world.peers:
        print(f"{peer}:")
        print(world.logs(peer) or "nothing yet\n", end="")


def requests():
    for line in World.named(setting("WORLD", "default")).requests():
        client = line["client"].rsplit(":", 1)[0]
        print(f"{line['time']} from {client} {line['method']} http://{line['host']}{line['target']} -> {line['status']}")
    print("in a test: self.world.requests()", file=sys.stderr)


def test():
    arguments = ["testworld", "discover", "--start-directory", str(ROOT / "testworld" / "tests"),
                 "--top-level-directory", str(ROOT), "--buffer", "--verbose"]
    if setting("TEST"):
        arguments += ["-k", setting("TEST")]
    unittest.main(module=None, argv=arguments)


COMMANDS = {"up": up, "down": down, "status": status, "owc": owc, "logs": logs, "requests": requests, "test": test}

if __name__ == "__main__":
    if len(sys.argv) != 2 or sys.argv[1] not in COMMANDS:
        sys.exit("The test world is run through make: " + ", ".join(f"make world-{command}" for command in COMMANDS))
    try:
        COMMANDS[sys.argv[1]]()
    except (Missing, CommandFailed) as problem:
        sys.exit(str(problem))
