import json
import os
import socket
import struct
import sys
from pathlib import Path

PROTOCOL_VERSION = 6
COMMAND_FIND_LINES = 4
COMMAND_SEND_MESSAGE = 5
COMMAND_SEND_DIRECT = 6
COMMAND_CALLBACK = 7
COMMAND_TAKE_MESSAGES = 8
COMMAND_PUNCH = 9
COMMAND_REACH_PEER = 21

RESPONSE_ERROR = 5
RESPONSE_OK = 6
RESPONSE_LINES = 7
RESPONSE_MESSAGES = 8


def encode_head(major, value):
    prefix = major << 5
    if value < 24:
        return bytes([prefix | value])
    if value < 0x100:
        return bytes([prefix | 24, value])
    if value < 0x10000:
        return bytes([prefix | 25]) + struct.pack(">H", value)
    if value < 0x100000000:
        return bytes([prefix | 26]) + struct.pack(">I", value)
    return bytes([prefix | 27]) + struct.pack(">Q", value)


def cbor_encode(value):
    if value is None:
        return b"\xf6"
    if isinstance(value, bool):
        return b"\xf5" if value else b"\xf4"
    if isinstance(value, int):
        if value >= 0:
            return encode_head(0, value)
        return encode_head(1, -1 - value)
    if isinstance(value, bytes):
        return encode_head(2, len(value)) + value
    if isinstance(value, str):
        raw = value.encode("utf-8")
        return encode_head(3, len(raw)) + raw
    if isinstance(value, list):
        return encode_head(4, len(value)) + b"".join(cbor_encode(item) for item in value)
    if isinstance(value, dict):
        return encode_head(5, len(value)) + b"".join(
            cbor_encode(k) + cbor_encode(v) for k, v in value.items()
        )
    raise TypeError(f"unsupported CBOR type: {type(value)}")


def decode_arg(data, pos, ai):
    if ai < 24:
        return ai, pos
    if ai == 24:
        return data[pos], pos + 1
    if ai == 25:
        return struct.unpack_from(">H", data, pos)[0], pos + 2
    if ai == 26:
        return struct.unpack_from(">I", data, pos)[0], pos + 4
    if ai == 27:
        return struct.unpack_from(">Q", data, pos)[0], pos + 8
    raise ValueError(f"unsupported CBOR additional info {ai}")


def cbor_decode_at(data, pos):
    head = data[pos]
    pos += 1
    major = head >> 5
    ai = head & 0x1F
    if major == 0:
        return decode_arg(data, pos, ai)
    if major == 1:
        val, pos = decode_arg(data, pos, ai)
        return -1 - val, pos
    if major == 2:
        length, pos = decode_arg(data, pos, ai)
        return data[pos : pos + length], pos + length
    if major == 3:
        length, pos = decode_arg(data, pos, ai)
        return data[pos : pos + length].decode("utf-8"), pos + length
    if major == 4:
        if ai == 31:
            items = []
            while data[pos] != 0xFF:
                item, pos = cbor_decode_at(data, pos)
                items.append(item)
            return items, pos + 1
        length, pos = decode_arg(data, pos, ai)
        items = []
        for _ in range(length):
            item, pos = cbor_decode_at(data, pos)
            items.append(item)
        return items, pos
    if major == 5:
        if ai == 31:
            result = {}
            while data[pos] != 0xFF:
                key, pos = cbor_decode_at(data, pos)
                val, pos = cbor_decode_at(data, pos)
                result[key] = val
            return result, pos + 1
        length, pos = decode_arg(data, pos, ai)
        result = {}
        for _ in range(length):
            key, pos = cbor_decode_at(data, pos)
            val, pos = cbor_decode_at(data, pos)
            result[key] = val
        return result, pos
    if major == 7:
        if ai == 20:
            return False, pos
        if ai == 21:
            return True, pos
        if ai in (22, 23):
            return None, pos
    raise ValueError(f"unsupported CBOR major {major} ai {ai}")


def cbor_decode(data):
    value, pos = cbor_decode_at(data, 0)
    if pos != len(data):
        raise ValueError("trailing CBOR bytes")
    return value


def recv_exact(sock, size):
    chunks = []
    remaining = size
    while remaining > 0:
        chunk = sock.recv(remaining)
        if not chunk:
            raise EOFError("unexpected EOF from control socket")
        chunks.append(chunk)
        remaining -= len(chunk)
    return b"".join(chunks)


def socket_path():
    xdg = os.environ.get("XDG_DATA_HOME")
    base = Path(xdg) if xdg else Path.home() / ".local" / "share"
    network = os.environ.get("OWC_NETWORK") or "owc-main"
    return base / "owc" / "networks" / network / "run" / "owc.sock"


def call(request):
    payload = cbor_encode(request)
    frame = struct.pack(">I", len(payload)) + payload
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as sock:
        sock.settimeout(20.0)
        sock.connect(str(socket_path()))
        sock.sendall(frame)
        length = struct.unpack(">I", recv_exact(sock, 4))[0]
        response = cbor_decode(recv_exact(sock, length))
    kind = response.get(1)
    if kind == RESPONSE_ERROR:
        error = response.get(5) or {}
        payload = {
            "code": error.get(0),
            "message": error.get(1),
            "kind": error.get(2),
        }
        sys.stderr.write(json.dumps(payload) + "\n")
        sys.exit(1)
    return response


def main():
    cmd = sys.argv[1]
    if cmd == "find-lines":
        resp = call({0: PROTOCOL_VERSION, 1: COMMAND_FIND_LINES, 3: {0: sys.argv[2], 1: sys.argv[3]}})
        if resp.get(1) != RESPONSE_LINES:
            sys.exit(f"unexpected response {resp}")
        holders = [{"peer_id": h[0], "addrs": h[1]} for h in (resp.get(6) or [])]
        print(json.dumps({"reach": resp.get(8), "holders": holders}))
    elif cmd == "send-message":
        resp = call({
            0: PROTOCOL_VERSION,
            1: COMMAND_SEND_MESSAGE,
            4: {0: sys.argv[2], 1: sys.argv[3], 2: sys.argv[4].encode("utf-8")},
        })
        if resp.get(1) != RESPONSE_OK:
            sys.exit(f"unexpected response {resp}")
    elif cmd == "send-direct":
        resp = call({
            0: PROTOCOL_VERSION,
            1: COMMAND_SEND_DIRECT,
            4: {1: sys.argv[2], 2: sys.argv[3].encode("utf-8")},
        })
        if resp.get(1) != RESPONSE_OK:
            sys.exit(f"unexpected response {resp}")
    elif cmd == "callback":
        resp = call({0: PROTOCOL_VERSION, 1: COMMAND_CALLBACK, 3: {0: sys.argv[2], 1: sys.argv[3]}})
        if resp.get(1) != RESPONSE_OK:
            sys.exit(f"unexpected response {resp}")
    elif cmd == "punch":
        resp = call({0: PROTOCOL_VERSION, 1: COMMAND_PUNCH, 3: {0: sys.argv[2], 1: sys.argv[3]}})
        if resp.get(1) != RESPONSE_OK:
            sys.exit(f"unexpected response {resp}")
    elif cmd == "reach":
        resp = call({0: PROTOCOL_VERSION, 1: COMMAND_REACH_PEER, 8: sys.argv[2]})
        if resp.get(1) != RESPONSE_OK:
            sys.exit(f"unexpected response {resp}")
    elif cmd == "take-messages":
        resp = call({0: PROTOCOL_VERSION, 1: COMMAND_TAKE_MESSAGES})
        if resp.get(1) != RESPONSE_MESSAGES:
            sys.exit(f"unexpected response {resp}")
        items = [
            {"from": m[0], "payload": m[1].decode("utf-8", errors="replace")}
            for m in (resp.get(7) or [])
        ]
        print(json.dumps(items))
    else:
        sys.exit(f"unknown command {cmd}")


if __name__ == "__main__":
    main()
