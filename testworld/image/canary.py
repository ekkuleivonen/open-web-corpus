import http.server
import pathlib
import signal
import socket
import sys
import threading


class Canary(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        print("REQUEST", self.headers.get("Host", "-"), self.path, flush=True)
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b"This is a private address. A crawler must never get here.\n")

    def log_message(self, *arguments):
        pass


class OverIPv4(http.server.ThreadingHTTPServer):
    address_family = socket.AF_INET


class OverIPv6(http.server.ThreadingHTTPServer):
    address_family = socket.AF_INET6


def serve_udp(address, port):
    family = socket.AF_INET6 if ":" in address else socket.AF_INET
    sock = socket.socket(family, socket.SOCK_DGRAM)
    sock.bind((address, port))
    while True:
        data, sender = sock.recvfrom(2048)
        print("REQUEST UDP", sender[0], sender[1], len(data), flush=True)


def listen(address, port):
    kind = OverIPv6 if ":" in address else OverIPv4
    threading.Thread(target=kind((address, port), Canary).serve_forever, daemon=True).start()
    threading.Thread(target=serve_udp, args=(address, port), daemon=True).start()


port = int(sys.argv[1])
for address in sys.argv[2:]:
    listen(address, port)
signal.signal(signal.SIGTERM, lambda *arguments: sys.exit(0))
pathlib.Path("/tmp/ready").touch()
while True:
    signal.pause()
