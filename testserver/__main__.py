"""Start the test server:  python3 -m testserver   (or: make run-test-server)"""
from __future__ import annotations

import argparse
import asyncio
import signal

from .app import DEFAULT_LOG, App


def main():
    parser = argparse.ArgumentParser(prog="python3 -m testserver", description=__doc__)
    parser.add_argument("--port", type=int, default=8080, help="the port the crawler talks to (default 8080; 0 picks a free one)")
    parser.add_argument("--control-port", type=int, default=8081, help="the request log and the expected lists (default 8081)")
    parser.add_argument("--canary-port", type=int, default=8082, help="the loopback port a crawler must never reach (default 8082)")
    parser.add_argument("--bind", default="127.0.0.1", help="the address to listen on (default 127.0.0.1)")
    parser.add_argument("--log", default=DEFAULT_LOG, help=f"the request log file, wiped at start (default {DEFAULT_LOG})")
    parser.add_argument("--seed", type=int, default=1, help="the seed of the generated hosts (default 1)")
    parser.add_argument("--batch", action="append", help="a batch of saved responses; may be repeated (default: every testdata/batch-*.tar.gz)")
    parser.add_argument("--no-replay", action="store_true", help="do not load any saved responses")
    args = parser.parse_args()
    asyncio.run(run(args))


async def run(args):
    app = App(port=args.port, control_port=args.control_port, canary_port=args.canary_port, bind=args.bind,
              log_path=args.log, seed=args.seed, batches=[] if args.no_replay else args.batch)
    await app.start()
    stop = asyncio.Event()
    loop = asyncio.get_running_loop()
    for sig in (signal.SIGINT, signal.SIGTERM):
        try:
            loop.add_signal_handler(sig, stop.set)
        except NotImplementedError:
            pass
    print(f"test server ready: main {app.bind}:{app.port}, control {app.bind}:{app.control_port}, "
          f"canary 127.0.0.1:{app.canary_port}, log {app.log_path}, "
          f"{len(app.replay.saved)} saved responses", flush=True)
    await stop.wait()
    await app.stop()


if __name__ == "__main__":
    main()
