import http.server
import pathlib
import signal
import socket
import sys
import threading


class Canary(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        print("VISIT", self.headers.get("Host", "-"), self.path, flush=True)
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b"This is a private address. A crawler must never get here.\n")

    def log_message(self, *arguments):
        pass


class OverIPv4(http.server.ThreadingHTTPServer):
    address_family = socket.AF_INET


class OverIPv6(http.server.ThreadingHTTPServer):
    address_family = socket.AF_INET6


def listen(address, port):
    kind = OverIPv6 if ":" in address else OverIPv4
    threading.Thread(target=kind((address, port), Canary).serve_forever, daemon=True).start()


port = int(sys.argv[1])
for address in sys.argv[2:]:
    listen(address, port)
signal.signal(signal.SIGTERM, lambda *arguments: sys.exit(0))
pathlib.Path("/tmp/ready").touch()
while True:
    signal.pause()
