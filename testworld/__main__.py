from __future__ import annotations

import os
import shlex
import sys
import unittest

from .world import ROOT, CommandFailed, Missing, World, shown_arguments


def setting(name, otherwise=""):
    return os.environ.get(name) or otherwise


def as_arguments(words):
    return ", ".join(repr(word) for word in words)


def the_world():
    return World.named(setting("WORLD", "default"))


def up():
    world = World(
        peers=int(setting("PEERS", "1")),
        open_peers=int(setting("OPEN_PEERS", "0")),
        router=setting("ROUTER", "closed"),
    )
    world.up(setting("WORLD", "default"))
    print(world.status())
    print(f"\nTry: make world-owc{world.setting} ARGS=\"crawl 'http://big.test/*' --limit 5\"")


def down():
    the_world().down()


def status():
    print(the_world().must_be_up().status())


def owc():
    peer = setting("PEER", "laptop-1")
    words = shlex.split(setting("ARGS"))
    code, _ = the_world().must_be_up().run_owc(peer, words, show_invitation=True)
    print(f"in a test: self.world.owc({as_arguments([peer, *shown_arguments(words)])})", file=sys.stderr)
    sys.exit(code)


def logs():
    world = the_world().must_be_up()
    for peer in [setting("PEER")] if setting("PEER") else world.peers:
        print(f"{peer}:")
        print(world.logs(peer) or "nothing yet\n", end="")


def requests():
    for line in the_world().must_be_up().requests():
        client = line["client"].rsplit(":", 1)[0]
        print(f"{line['time']} from {client} {line['method']} http://{line['host']}{line['target']} -> {line['status']}")
    print("in a test: self.world.requests()", file=sys.stderr)


def events():
    for line in the_world().must_be_up().events():
        rest = " ".join(
            f"{key}={value}"
            for key, value in line.items()
            if key not in ("timestamp", "on", "level", "message", "target")
        )
        print(
            f"{line.get('timestamp', '')} {line['on']:<10} {line.get('level', ''):<5} {line.get('message', '')} {rest}".rstrip()
        )
    print("in a test: self.world.events()", file=sys.stderr)


def peers(name):
    return [peer for peer in setting(name).replace(",", " ").split() if peer]


def kill():
    peer = setting("PEER", "laptop-1")
    the_world().must_be_up().kill_peer(peer)
    print(f"in a test: self.world.kill_peer({peer!r})", file=sys.stderr)


def start():
    peer = setting("PEER", "laptop-1")
    the_world().must_be_up().start_again(peer)
    print(f"in a test: self.world.start_again({peer!r})", file=sys.stderr)


def cut():
    world = the_world().must_be_up()
    side, other_side, without_server = peers("SIDE"), peers("OTHER_SIDE"), peers("WITHOUT_SERVER")
    world.cut(side, other_side, without_server)
    shown = [repr(side)] + [f"{name}={value!r}" for name, value in [("other_side", other_side), ("without_server", without_server)] if value]
    print(f"in a test: self.world.cut({', '.join(shown)})", file=sys.stderr)


def mend():
    the_world().must_be_up().mend()
    print("in a test: self.world.mend()", file=sys.stderr)


def test():
    os.environ["OWC_WORLD_TEST"] = "1"
    arguments = ["testworld", "discover", "--start-directory", str(ROOT / "testworld" / "tests"),
                 "--top-level-directory", str(ROOT), "--buffer", "--verbose"]
    if setting("TEST"):
        arguments += ["-k", setting("TEST")]
    unittest.main(module=None, argv=arguments)


COMMANDS = {"up": up, "down": down, "status": status, "owc": owc, "logs": logs, "requests": requests,
            "events": events, "kill": kill, "start": start, "cut": cut, "mend": mend, "test": test}

if __name__ == "__main__":
    if len(sys.argv) != 2 or sys.argv[1] not in COMMANDS:
        sys.exit("The test world is run through make: " + ", ".join(f"make world-{command}" for command in COMMANDS))
    try:
        COMMANDS[sys.argv[1]]()
    except (Missing, CommandFailed) as problem:
        sys.exit(str(problem))
