import asyncio
import json
import sys
from pathlib import Path

from testserver.app import App
from testserver.core import Response
from testserver.scenarios import HTML, page


def pages(app, load, count):
    saved = [s for s in app.replay.saved if s.row.get('actual_format') == 'html' and s.row['status'] == 200
             and 0 < len(s.body) <= 128 * 1024]
    if load == 'cross':
        return {'http://status.test/redirect/other-site': 'test server redirect',
                'http://other.test/landing': 'test server destination'}
    if load == 'small':
        targets = [(f'site-{i}.test', '/') for i in range(count)]
    else:
        targets = [('sample.test', f'/set/{i}') for i in range(count - 1)]
    manifest = {}
    for i, (host, target) in enumerate(targets):
        entry = saved[i % len(saved)]
        app.replay.by_address[host, target] = entry
        app.hosts[host] = ('saved', app.replay.handle)
        manifest[f'http://{host}{target}'] = f'{entry.batch}/{entry.id}'
    if load != 'small':
        links = [(path, path) for _, path in targets]
        body = page('Saved pages', links)

        async def site(request, conn):
            if request.target == '/set/':
                return Response(body=body, content_type=HTML)
            return await app.replay.handle(request, conn)

        app.hosts['sample.test'] = ('saved', site)
        manifest['http://sample.test/set/'] = 'generated contents page'
    return manifest


async def serve(load, count):
    app = App(bind='0.0.0.0', port=80, log_path='/tmp/requests.jsonl')
    await app.start()
    manifest = pages(app, load, int(count))
    Path('/tmp/pages.json').write_text(json.dumps(manifest))
    await asyncio.Event().wait()


if __name__ == '__main__':
    asyncio.run(serve(*sys.argv[1:]))
