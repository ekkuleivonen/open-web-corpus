import json
import os
import re
from pathlib import Path
import subprocess
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from urllib.parse import urlsplit

from .world import BROWSER_MOUNT, FOLDER, IMAGE, ROOT, TARGET_VOLUME, World, build_image, build_owc, check_docker, checked, run

DATA = '/root/.local/share/owc/peer'


@dataclass(frozen=True)
class Scenario:
    peers: int
    network: str
    load: str
    pages: int
    question: str = ''


SCENARIOS = {
    'alone': Scenario(1, 'open', 'site', 6, 'count'),
    'keep': Scenario(4, 'open', 'site', 6),
    'count': Scenario(5, 'open', 'site', 6, 'count'),
    'history': Scenario(5, 'home', 'history', 3, 'history'),
    'cross': Scenario(10, 'open', 'cross', 2),
    'join': Scenario(10, 'unequal', 'site', 100, 'join'),
    'live': Scenario(5, 'slow', 'site', 40, 'live'),
    'change': Scenario(5, 'join', 'site', 6),
    'down': Scenario(5, 'restart', 'site', 6, 'down'),
    'fetch': Scenario(50, 'open', 'fetch', 200),
    'small': Scenario(10, 'open', 'small', 1000),
    'big': Scenario(10, 'open', 'site', 1000),
}


def release(way, report):
    check_docker()
    build_image()
    binary = os.getenv('OWC_BIN')
    ref = 'origin/main' if way == 'origin-main' else os.getenv('OWC_REF')
    if way != 'origin-main' and binary and ref:
        raise ValueError('Choose either OWC_BIN or OWC_REF')
    if ref:
        revision = run('git', 'rev-parse', '--verify', '--end-of-options', ref + '^{commit}').strip()
        report['revision'] = revision
        target = FOLDER / '_releases' / revision
        with tempfile.TemporaryDirectory() as source:
            archive = Path(source) / 'source.tar'
            run('git', 'archive', '-o', archive, revision)
            run('tar', '-xf', archive, '-C', source)
            ranking = [] if way == 'origin-main' else ['--bin', 'owc-ranking']
            run('cargo', 'build', '--release', '--locked', '--bin', 'owc', *ranking, '--target-dir', target,
                cwd=source, shown=True)
        binary = target / 'release' / 'owc'
    elif binary:
        binary = Path(binary).resolve(strict=True)
        if not binary.is_file() or 'debug' in binary.parts:
            raise ValueError('OWC_BIN must name a release executable')
        report['supplied_release'] = str(binary)
    else:
        report['revision'] = run('git', 'rev-parse', 'HEAD').strip()
        target = build_owc(release=True)
        if target == TARGET_VOLUME:
            return target
        binary = Path(target) / 'release' / 'owc'
    return str(binary)


def mount(target):
    if target == TARGET_VOLUME:
        return f'{target}:/target:ro'
    return f'{target}:/target/release/owc:ro'


class ComparisonWorld(World):
    def __init__(self, scenario, group, target):
        self.target = target
        self.cgroup_parent = os.getenv('WORLD_CGROUP_PARENT')
        self.scenario = scenario
        self.command_seconds = {'crawl': max(180, scenario.pages * 4), 'sql': 180}
        home = scenario.peers - 1 if scenario.network == 'home' else 0
        super().__init__(peers=home, open_peers=scenario.peers - home,
                         routers=['closed'] * max(1, min(home, 4)), auto_start=False)
        self.writer = self.open_peers[0]
        self.others = [p for p in self.peers if p != self.writer]
        self.newcomer = self.others[-1] if scenario.network == 'join' else None
        self.fixture = FOLDER / '_members' / checked(group) / f'{home}-{len(self.open_peers)}'

    def up(self, name):
        address = self.fixture / 'address'
        numbers = [int(address.read_text().split('.')[2])] if address.exists() else range(59, -1, -1)
        super().up(name, numbers)

    def owc_for_install(self, target):
        return mount(target), '/target/release/owc'

    def compose(self, target):
        spec = super().compose(target)
        services = spec['services']
        if self.cgroup_parent:
            for service in services.values():
                service['cgroup_parent'] = self.cgroup_parent
        services['server']['command'] = ['python3', '-m', 'testworld.pages', self.scenario.load,
                                         str(self.scenario.pages)]
        for i, peer in enumerate(self.peers):
            service = services[peer]
            service['environment'] = {**self.browser_environment(), 'PATH': '/target/release:/usr/bin:/bin'}
            service['volumes'] = [mount(target), BROWSER_MOUNT]
            if peer == self.writer and target != TARGET_VOLUME:
                ranking = Path(target).with_name('owc-ranking')
                if ranking.is_file():
                    service['volumes'].append(f'{ranking}:/target/release/owc-ranking:ro')
            service['volumes'].append(f'{ROOT}/testworld/copies.py:/opt/copies.py:ro')
            service['mem_limit'] = '3g'
            if self.scenario.network == 'unequal':
                service['cpus'] = 2 if i % 2 else 0.5
        return spec

    def each(self, action):
        with ThreadPoolExecutor(6) as pool:
            return dict(zip(self.peers, pool.map(action, self.peers)))

    def write(self, peer, path, text):
        run('docker', 'exec', '-i', self.container(peer), 'tee', path, input=text)

    def membership(self, way):
        fixture = self.fixture
        directory = fixture.parent
        directory.mkdir(mode=0o700, parents=True, exist_ok=True)
        if not fixture.exists():
            options = ['--copies', '3'] if way == 'origin-main' else []
            self.owc(self.writer, 'network', 'create', '--yes', *options, '--max-age-seconds', '8')
            ticket = self.owc(self.writer, 'network', 'invite').strip()
            for peer in self.others:
                self.join(peer, ticket, '--no-start')
            self.owc(self.writer, 'peer', 'stop')
            with tempfile.TemporaryDirectory(dir=directory) as tmp:
                for peer in self.peers:
                    files = ['peer.key', 'fleet.key', 'network.json']
                    if peer == self.writer:
                        files.append('iroh-ports.json')
                    with open(f'{tmp}/{peer}', 'wb') as dest:
                        subprocess.run(['docker', 'exec', self.container(peer), 'tar', 'cf', '-', '-C', DATA, *files],
                                       stdout=dest, check=True)
                with open(f'{tmp}/address', 'w') as dest:
                    dest.write(self.peer_address(self.writer))
                os.rename(tmp, fixture)
        else:
            for peer in self.peers:
                run('docker', 'exec', self.container(peer), 'mkdir', '-p', DATA)
                with (fixture / peer).open('rb') as source:
                    subprocess.run(['docker', 'exec', '-i', self.container(peer), 'tar', 'xf', '-', '-C', DATA],
                                   stdin=source, check=True)
        def identity(peer):
            path = f'{DATA}/network.json'
            member = json.loads(run('docker', 'exec', self.container(peer), 'cat', path))
            settings = member['network']['protection']
            if way == 'origin-main' and 'copies' not in settings:
                settings.update(copies=3, offline_grace_seconds=86400)
                self.write(peer, path, json.dumps(member))
            return member['peer']

        return self.each(identity)

    def placement(self, way, ids, pages):
        self.crawls = way == 'holders'
        self.start()
        status = self.status_of(self.writer)
        if status['protection'].get('copies', 3) != 3 or status['protection']['max_age_seconds'] != 8:
            raise ValueError('Expected three copies and an eight-second sealing age')
        if ('archives' in status) == self.crawls:
            raise ValueError('The peer did not start with the requested placement')
        if not self.crawls:
            return {}
        active = {p: key for p, key in ids.items() if p != self.newcomer}
        return self.predict(active, {urlsplit(url).hostname for url in pages})

    def predict(self, ids, sites):
        def weights(peer):
            rows = json.loads(self.owc(peer, 'board', '--json'))['board']
            if not all(r.get('rendersPages', True) for r in rows):
                return {}
            return {r['peerId']: (r['storageOffered'], r.get('cpuMillicores'), r.get('memoryBytes'), r.get('fleetId')) for r in rows}

        names = {key: peer for peer, key in ids.items()}
        deadline = time.monotonic() + 90
        with ThreadPoolExecutor(6) as pool:
            while True:
                boards = list(pool.map(weights, ids))
                board = boards[0]
                if board.keys() == names.keys() and all(b == board for b in boards):
                    break
                if time.monotonic() >= deadline:
                    raise TimeoutError(f'Expected matching weights for {len(ids)} peers, board sizes: {[len(b) for b in boards]}')
                time.sleep(0.5)
        self.weights = {names[key]: weight for key, weight in board.items()}
        if any(cpu is not None or memory is not None for _, cpu, memory, _ in board.values()):
            lines = ['job archive'] + [f'offer {key} {fleet} {storage or 0} {cpu or 0} {memory or 0} 1' if fleet
                                       else f'offer {key} {storage or 0} {cpu or 0} {memory or 0}'
                                       for key, (storage, cpu, memory, fleet) in board.items()]
        else:
            lines = [f'peer {key} {storage}' for key, (storage, _, _, _) in board.items()]
        lines.extend(f'key {site}' for site in sorted(sites))
        output = run('docker', 'exec', '-i', self.container(self.writer), '/target/release/owc-ranking',
                     input='\n'.join(lines) + '\ntake 3\n')
        holders = {site: [names[key] for key in keys] for site, *keys in (line.split() for line in output.splitlines()[1:])}
        if holders.keys() != set(sites) or any(len(set(group)) != min(3, len(ids)) for group in holders.values()):
            raise ValueError('The ranking did not name the expected number of holders for each site')
        return holders

    def reader(self, holders):
        if not self.others:
            return self.writer
        for peer in reversed(self.others):
            if not any(peer in group for group in holders.values()):
                return peer
        raise ValueError('No asking peer outside the holders and crawl starter')

    def kept(self, record, holders):
        if not holders:
            return len(record['peers']) >= min(3, len(self.peers))
        site = urlsplit(record['url']).hostname
        return bool(holders.get(site)) and set(holders[site]) <= set(record['peers'])

    def status_of(self, peer):
        return json.loads(self.owc(peer, 'status', '--json'))['peer']

    def start(self):
        for i, peer in enumerate(self.peers):
            if self.scenario.network == 'slow':
                run('docker', 'run', '--rm', '--network', f'container:{self.container(peer)}',
                    '--cap-add', 'NET_ADMIN', IMAGE, 'tc', 'qdisc', 'add', 'dev', 'eth0', 'root',
                    'netem', 'delay', '40ms', 'loss', '0.5%', 'rate', '10mbit')
            if self.scenario.network == 'unequal':
                limits = {'cpu_millicores': 2000 if i % 2 else 500, 'disk_bytes': (256 if i % 2 else 4096) << 20}
                self.write(peer, f'{DATA}/contribution.json', json.dumps(limits))
        self.owc(self.writer, 'peer', 'start')
        for peer in self.others:
            if peer != self.newcomer:
                self.owc(peer, 'peer', 'start')
        self.wait_for_neighbours(p for p in self.peers if p != self.newcomer)

    def wait_for_neighbours(self, peers):
        deadline = time.monotonic() + 90
        for peer in peers:
            while self.others and not any(self.status_of(peer)['neighbours'].values()):
                if time.monotonic() > deadline:
                    raise TimeoutError(f'{peer} has no neighbour with a contribution')
                time.sleep(0.5)

    def memory_peak(self, peer):
        value = run('docker', 'exec', self.container(peer), 'sh', '-c',
                    'if test -r /sys/fs/cgroup/memory.peak; then cat /sys/fs/cgroup/memory.peak; fi')
        return int(value) if value.strip() else None

    def traffic(self, peer):
        base = '/sys/class/net/eth0/statistics'
        tx, rx = run('docker', 'exec', self.container(peer), 'cat', f'{base}/tx_bytes', f'{base}/rx_bytes').split()
        return int(tx), int(rx)

    def copies(self):
        records = self.each(lambda p: json.loads(run('docker', 'exec', self.container(p), 'python3', '/opt/copies.py')))
        return by_capture(records)

    def collect(self, args, expected):
        output = self.owc(self.writer, 'crawl', *args)
        if self.crawls:
            reports = re.findall(r'^crawl for .+: (?:finished|capped), (\d+) pages? captured$', output, re.MULTILINE)
            if sum(map(int, reports)) != expected:
                raise ValueError(f'Expected crawls for {expected} pages, got {reports}: {output[-500:]}')
        return output.count(': capped,')

    def crawl(self, pages):
        load = self.scenario.load
        if load == 'history':
            url = next(iter(pages))
            return sum(self.collect([url, '--limit', '1'], 1) for _ in range(self.scenario.pages))
        if load == 'small':
            self.write(self.writer, '/tmp/sites', ''.join(f'{url} --limit 1\n' for url in pages))
            args = ['--file', '/tmp/sites']
        elif load == 'cross':
            args = ['http://*.test/*', '--from', 'http://status.test/redirect/other-site', '--limit', '2']
        else:
            args = ['http://sample.test/set/*', '--from', 'http://sample.test/set/', '--limit', str(len(pages))]
        return self.collect(args, len(pages))


def by_capture(records):
    copies = {}
    for peer, entries in records.items():
        for record, url in entries.items():
            copies.setdefault(record, {'url': url, 'peers': []})['peers'].append(peer)
    return copies
