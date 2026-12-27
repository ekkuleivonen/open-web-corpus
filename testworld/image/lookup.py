import pathlib
import signal
import socket
import struct
import sys

TXT = 16
FOUND = 0x8580
NO_SUCH_NAME = 0x8583

signal.signal(signal.SIGTERM, lambda *arguments: sys.exit(0))
folder = pathlib.Path(sys.argv[1])
server = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
server.bind(("0.0.0.0", 53))
while True:
    query, sender = server.recvfrom(4096)
    labels, end = [], 12
    while length := query[end]:
        labels.append(query[end + 1:end + 1 + length].decode())
        end += 1 + length
    end += 5
    kind, = struct.unpack("!H", query[end - 4:end - 2])
    record = folder / ".".join(labels).lower()
    known = record.is_file()
    texts = record.read_text().splitlines() if known and kind == TXT else []
    print("LOOKUP", record.name, texts, flush=True)
    answer = struct.pack("!2s5H", query[:2], FOUND if known else NO_SUCH_NAME, 1, len(texts), 0, 0) + query[12:end]
    for text in texts:
        answer += struct.pack("!3HIHB", 0xC00C, TXT, 1, 1, len(text) + 1, len(text)) + text.encode()
    server.sendto(answer, sender)
