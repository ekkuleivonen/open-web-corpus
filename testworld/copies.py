import json
from pathlib import Path

from warcio.archiveiterator import ArchiveIterator


root = Path('/root/.local/share/owc/peer')
records = {}
for area in ('archive', 'replicas'):
    for path in (root / area).rglob('*.warc.gz'):
        try:
            with path.open('rb') as archive:
                for record in ArchiveIterator(archive):
                    if record.rec_type == 'response':
                        headers = record.rec_headers
                        body = record.raw_stream.read()
                        if len(body) == int(record.http_headers.get_header('Content-Length', len(body))):
                            records[headers.get_header('WARC-Record-ID')] = headers.get_header('WARC-Target-URI')
        except FileNotFoundError:
            continue
print(json.dumps(records))
