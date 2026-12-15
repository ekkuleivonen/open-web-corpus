import gzip
import hashlib
import re
from pathlib import Path
from urllib.request import Request, urlopen


PAGE = 'https://db-ip.com/db/download/ip-to-country-lite'
DATABASE = Path(__file__).resolve().parents[1] / 'crates/owc/dbip-country-lite.mmdb'


def download(url):
    return urlopen(Request(url, headers={"User-Agent": "Open Web Corpus release (github.com/ekkuleivonen/open-web-corpus)"}), timeout=60)


def main():
    with download(PAGE) as response:
        page = response.read().decode()
    link = re.search(r'https://download\.db-ip\.com/free/dbip-country-lite-\d{4}-\d{2}\.mmdb\.gz', page)
    if not link:
        raise ValueError('DB-IP Country Lite download link not found')
    print(link.group())
    with download(link.group()) as response, gzip.GzipFile(fileobj=response) as archive:
        data = archive.read(32 << 20)
    if hashlib.sha1(data).hexdigest() not in page or b'\xab\xcd\xefMaxMind.com' not in data:
        raise ValueError('DB-IP Country Lite did not match the published checksum or format')
    DATABASE.write_bytes(data)


if __name__ == '__main__':
    main()
