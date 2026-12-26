import argparse
import csv
import gzip
import hashlib
import io
import ipaddress
import json
from pathlib import Path
from urllib.request import Request, urlopen

FOLDER = Path(__file__).resolve().parents[1] / "crates/owc/data-centres"
RELEASES = "https://github.com/openasn/openasn/releases/download"
EVIDENCE = ("bad_asn", "cdn", "hosting_extra", "datacenter_range")
FAMILIES = {"4": (32, 4), "6": (128, 8)}


def download(release, name, most):
    request = Request(f"{RELEASES}/{release}/{name}", headers={"User-Agent": "fetch-client/1.0"})
    with urlopen(request, timeout=120) as response:
        data = response.read(most + 1)
    if len(data) > most:
        raise ValueError(f"{name} is larger than expected")
    return data


def choose(pin, release, manifest):
    licences = {source["id"]: source["license_sha256"] for source in manifest["sources"]}
    if licences != pin["licences"]:
        changed = sorted(dict(licences.items() ^ pin["licences"].items()))
        raise ValueError(
            f"the terms or sources changed: {', '.join(changed)}. Read them, "
            "then update NOTICES.md and the licences in release.json"
        )
    digest = next(file["sha256"] for file in manifest["files"] if file["name"] == "openasn.csv.gz")
    return {"release": release, "sha256": digest, "licences": licences}


def reduce(rows):
    bounds = {family: [] for family in FAMILIES}
    for row in rows:
        if row["core_verdict"] != "hosting" or all(row[field] != "1" for field in EVIDENCE):
            continue
        family = row["ip_version"]
        bits, width = FAMILIES[family]
        first, last = (ipaddress.ip_address(row[field]) for field in ("start_ip", "end_ip"))
        if {first.version, last.version} != {int(family)}:
            raise ValueError(f"{first} to {last} is not IPv{family}")
        spare = bits - 8 * width
        start, end = int(first), int(last) + 1
        table = bounds[family]
        if start >= end or table and start < table[-1] or (start | end) % (1 << spare) or end >> bits:
            raise ValueError(f"{first} to {last} is out of order or splits a network")
        if table and table[-1] == start:
            table.pop()
        else:
            table.append(start)
        table.append(end)
    if not all(bounds.values()):
        raise ValueError("a table is empty")
    return {
        family: [(bound >> (bits - 8 * width)).to_bytes(width, "big") for bound in bounds[family]]
        for family, (bits, width) in FAMILIES.items()
    }


def write(folder, pin, data):
    if hashlib.sha256(data).hexdigest() != pin["sha256"]:
        raise ValueError("openasn.csv.gz does not match its pinned hash")
    with gzip.open(io.BytesIO(data), "rt", encoding="utf-8", newline="") as rows:
        tables = reduce(csv.DictReader(rows))
    hashes = {}
    for family, bounds in tables.items():
        path = folder / f"ipv{family}.bin"
        table = b"".join(bounds)
        same = path.exists() and path.read_bytes() == table
        path.write_bytes(table)
        hashes[path.name] = hashlib.sha256(table).hexdigest()
        print(f"IPv{family}: {len(bounds) // 2} ranges, {len(table)} bytes, {'unchanged' if same else 'changed'}")
    (folder / "release.json").write_text(json.dumps(pin | {"tables": hashes}, indent=2) + "\n")


def main():
    parser = argparse.ArgumentParser(description="Make the table of data-centre addresses from an OpenASN release.")
    parser.add_argument("--release", help="move the pin to this dated release, such as v2026.12.20")
    release = parser.parse_args().release
    pin = json.loads((FOLDER / "release.json").read_text())
    if release and release != pin["release"]:
        pin = choose(pin, release, json.loads(download(release, "manifest.json", 1 << 20)))
    print(f"OpenASN {pin['release']}")
    write(FOLDER, pin, download(pin["release"], "openasn.csv.gz", 32 << 20))


if __name__ == "__main__":
    main()
