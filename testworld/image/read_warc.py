import json
import sys
from pathlib import Path

from warcio.archiveiterator import ArchiveIterator


path, = Path(sys.argv[1]).rglob("*.warc.gz")
with path.open("rb") as archive, path.open("rb") as direct:
    records = ArchiveIterator(archive)
    for record in records:
        offset = records.get_record_offset()
        direct.seek(offset)
        member = next(ArchiveIterator(direct))
        headers = member.rec_headers
        print(json.dumps({
            "offset": offset,
            "type": member.rec_type,
            "content_type": headers.get_header("Content-Type"),
            "id": headers.get_header("WARC-Record-ID"),
            "target": headers.get_header("WARC-Target-URI"),
            "refers_to": headers.get_header("WARC-Refers-To"),
            "concurrent_to": headers.get_header("WARC-Concurrent-To"),
            "headers": member.http_headers.headers if member.http_headers else [],
            "body": member.raw_stream.read().hex() if member.rec_type == "response" else None,
        }))
